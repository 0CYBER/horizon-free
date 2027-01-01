use super::*;

pub(super) fn option_widget(s: &Settings, opt: Opt, x: f32, y: f32, w: f32) -> Widget {
    // OptionsSubScreen.addContents: the narrator button is active only while
    // the narrator is (`narratorButton.active = narrator.isActive()`).
    if !opt.available() || opt == Opt::Narrator && !horizon_narrator::is_active() {
        return inactive(button(x, y, w, opt.label(s), Act::Cycle(opt)));
    }
    // VideoSettingsScreen.tick: Max Anisotropy only works with Anisotropic filtering.
    if opt == Opt::MaxAnisotropy && s.file.int("textureFiltering") != 2 {
        return inactive(button(x, y, w, opt.label(s), Act::Cycle(opt)));
    }
    match opt.kind(s) {
        Kind::Slider(v) => Widget {
            x,
            y,
            w,
            h: 20.0,
            kind: WKind::Slider {
                label: opt.label(s),
                value: v,
                opt,
            },
            list: false,
            row: 0,
        },
        Kind::Cycle => button(x, y, w, opt.label(s), Act::Cycle(opt)),
    }
}
/// The least GUI size a shell screen lays its keys out for, before it has been drawn at its own.
pub(super) const MIN_KEY_GUI: (f32, f32) = (480.0, 240.0);
/// Rows of an OptionsList: (big?, options) or a header.
pub(super) enum Row {
    Big(Opt),
    Pair(Opt, Option<Opt>),
    Header(&'static str),
    /// A heading the page makes at run time, by lang key (the Music page's groups).
    Heading(String),
    /// A line of grey text (a path).
    Note(String),
    Buttons(Widget, Option<Widget>),
    /// A text setting (its label, then its field) or a text list's entry (its field, then its
    /// remove button).
    Field {
        label: Option<Text>,
        field: Widget,
        remove: Option<Widget>,
    },
    /// A keybind row on a list page (label, change button, reset button).
    Key {
        label: Text,
        change: Widget,
        reset: Widget,
    },
}
/// `Options.directionalAudio`: a tooltip per displayed value.
pub(super) fn directional_audio_tooltip(enabled: bool) -> &'static str {
    if enabled {
        "options.directionalAudio.on.tooltip"
    } else {
        "options.directionalAudio.off.tooltip"
    }
}

/// A widget's tooltip (`setTooltip`), unwrapped: drawn while hovered, and
/// its narration's hint.
pub(super) fn tooltip_text(ui: &OptionsUi, s: &Settings, wd: &Widget) -> Option<Text> {
    if let WKind::Field {
        act: Act::NativeField(i, j, _),
        ..
    } = &wd.kind
    {
        let key = u16::try_from(*i)
            .ok()
            .zip(u16::try_from(*j).ok())
            .map(|(i, j)| Opt::ModSetting(i, j).tooltip_key(s))?;
        return lang::has(&key).then(|| tr(&key));
    }
    let WKind::Button { act, .. } = &wd.kind else {
        let WKind::Slider { opt, .. } = &wd.kind else {
            return None;
        };
        let key = opt.tooltip_key(s);
        let Opt::Page(page, row) = opt else {
            return lang::has(&key).then(|| tr(&key));
        };
        return pages::tooltip(*page, *row);
    };
    let mut tip = None;
    if let Act::Extra(item) = act {
        tip = Some(Text::literal(item.description_text()));
    }
    if let Act::Push(page) = act
        && let Some(text) = pages::horizon_page_tooltip(*page)
    {
        tip = Some(tr(text));
    }
    let key = match act {
        Act::Cycle(Opt::DirectionalAudio) if ui.split_guest => {
            Some(directional_audio_tooltip(ui.split_directional).into())
        }
        Act::Cycle(opt) => Some(opt.tooltip_key(s)),
        // A toggle, choice or colour button carries its setting's tooltip, like its slider.
        Act::NativeSetting(i, j) => u16::try_from(*i)
            .ok()
            .zip(u16::try_from(*j).ok())
            .map(|(i, j)| Opt::ModSetting(i, j).tooltip_key(s)),
        Act::Push(Page::Language) => Some("options.language.tooltip".into()),
        Act::Push(Page::Accessibility) => Some("options.accessibility.tooltip".into()),
        Act::TouchEditor => Some("horizon.touch.editor.tooltip".into()),
        _ => None,
    };
    if let Some(key) = key.filter(|key| lang::has(key)) {
        tip = Some(tr(&key));
    }
    if let Act::Cycle(Opt::GraphicsBackend) = act {
        tip = Some(graphics_api_tooltip(s));
    }
    match act {
        Act::Cycle(opt) if !opt.available() => Some(tr("horizon.options.unavailable")),
        Act::ModKey(i, k) => {
            let installed = s.mods.installed.get(*i)?;
            let mapping = installed.native.as_ref()?.mappings.get(*k)?;
            let (key, modifiers) = s.mods.binding(
                &installed.id,
                &mapping.id,
                (&mapping.key, mapping.modifiers),
            );
            let conflicts = key_conflicts(
                s,
                &installed.id,
                &mapping.id,
                &key,
                modifiers,
                mapping.context,
                key == mapping.key && modifiers == mapping.modifiers,
            );
            if conflicts.is_empty() {
                return tip;
            }
            Some(Text::translate(
                "controls.keybinds.duplicateKeybinds",
                &[Text::literal(conflicts.join(", "))],
            ))
        }
        Act::Key(name) => {
            let conflicts = key_conflicts(
                s,
                "",
                name,
                s.keys.get(name),
                0,
                crate::mod_list::KeyConflictContext::Universal,
                s.keys.is_default(name),
            );
            if conflicts.is_empty() {
                return tip;
            }
            let names = conflicts.join(", ");
            Some(Text::translate(
                "controls.keybinds.duplicateKeybinds",
                &[Text::literal(names)],
            ))
        }
        _ => tip,
    }
}
/// The value part of an option's message (`CycleButton.createLabelForValue`):
/// its `options.generic_value` message without the caption.
pub(super) fn option_value(opt: Opt, s: &Settings) -> String {
    let full = opt.label(s).plain();
    let marker = "\u{1}";
    let template = generic(opt.caption(), Text::literal(marker)).plain();
    match template.split_once(marker) {
        Some((before, after))
            if full.len() >= before.len() + after.len()
                && full.starts_with(before)
                && full.ends_with(after) =>
        {
            full[before.len()..full.len() - after.len()].to_owned()
        }
        _ => full,
    }
}
/// What widget `wd` narrates, over what `ui::button` or `ui::slider`
/// recorded for it (`n`): a cycle button the value a click moves to (worked
/// out only while it may be narrated: under the mouse or focused), a key
/// bind's buttons `narrator.controls.*`, its tooltip as a hint; a list row's
/// widget belongs to the list keyed `list`.
pub(super) fn narrate_widget(
    ui: &OptionsUi,
    n: &mut crate::widgets::Narratable,
    s: &Settings,
    wd: &Widget,
    hover: bool,
    list: u64,
    framebuffer: [i32; 2],
) {
    use crate::widgets::What;
    if let WKind::Button { label, active, act } = &wd.kind {
        let t = |key: &str, args: &[Text]| Text::translate(key, args).plain();
        let bind = |name: Text, bound: bool| {
            if bound {
                let button = Text::translate("gui.narrate.button", std::slice::from_ref(label));
                t("narrator.controls.bound", &[name, button])
            } else {
                t("narrator.controls.unbound", &[name])
            }
        };
        let active = *active;
        match act {
            Act::Cycle(opt) if active => {
                let next = if hover || crate::widgets::narration_focused(n.rect) {
                    let mut next = s.clone();
                    opt.cycle(&mut next, false, framebuffer);
                    option_value(*opt, &next)
                } else {
                    String::new()
                };
                n.what = What::Cycle {
                    message: label.plain(),
                    next,
                    active,
                };
            }
            Act::ModKey(i, k) | Act::ResetModKey(i, k) => {
                if let Some(installed) = s.mods.installed.get(*i)
                    && let Some(mapping) = installed
                        .native
                        .as_ref()
                        .and_then(|page| page.mappings.get(*k))
                {
                    let title = if matches!(act, Act::ResetModKey(..)) {
                        t("narrator.controls.reset", &[tr(&mapping.label)])
                    } else {
                        let (key, _) = s.mods.binding(
                            &installed.id,
                            &mapping.id,
                            (&mapping.key, mapping.modifiers),
                        );
                        bind(tr(&mapping.label), key != "key.keyboard.unknown")
                    };
                    n.what = What::Named { title, active };
                }
            }
            Act::Key(name) => {
                let bound = s.keys.get(name) != "key.keyboard.unknown";
                n.what = What::Named {
                    title: bind(tr(name), bound),
                    active,
                };
            }
            Act::ResetKey(name) => {
                n.what = What::Named {
                    title: t("narrator.controls.reset", &[tr(name)]),
                    active,
                };
            }
            _ => {}
        }
    }
    n.hint = tooltip_text(ui, s, wd).map(|tip| tip.plain());
    if wd.list {
        // Stable while the list scrolls: its row and column.
        n.key = crate::widgets::key_of(&(list, wd.row, wd.x.round() as i32));
        n.parent = Some((list, wd.row));
    }
}
/// A list's rows as they are laid out: the row of each widget pushed and
/// each row's band, for the narration (`ContainerObjectSelectionList`'s
/// entries and the one under the mouse).
#[derive(Default)]
pub(super) struct ListRows {
    start: usize,
    top: f32,
    pub(super) bands: Vec<[f32; 2]>,
}
impl ListRows {
    /// A row starts at `y` with the next widget pushed.
    pub(super) fn begin(&mut self, out: &[Widget], y: f32) {
        self.start = out.len();
        self.top = y;
    }
    /// The row ends at `y`: the widgets pushed since `begin` are in it.
    pub(super) fn end(&mut self, out: &mut [Widget], y: f32) {
        let row = self.bands.len();
        out[self.start..].iter_mut().for_each(|w| w.row = row);
        self.bands.push([self.top, y]);
    }
}
pub(super) fn pairs(opts: &[Opt]) -> Vec<Row> {
    opts.chunks(2)
        .map(|c| Row::Pair(c[0], c.get(1).copied()))
        .collect()
}

impl OptionsUi {
    pub(super) fn filter_option_rows(&self, rows: Vec<Row>) -> Vec<Row> {
        let query = self.settings_search.value.to_lowercase();
        if query.is_empty() {
            return rows;
        }
        let mut filtered = Vec::new();
        let mut pending_header = None;
        for row in rows {
            let matches = |opt: Opt| lang::get(opt.caption()).to_lowercase().contains(&query);
            let visible = match row {
                Row::Header(key) => {
                    pending_header = Some(key);
                    continue;
                }
                Row::Big(opt) if matches(opt) => vec![Row::Big(opt)],
                Row::Pair(a, b) => pairs(
                    &[Some(a), b]
                        .into_iter()
                        .flatten()
                        .filter(|opt| matches(*opt))
                        .collect::<Vec<_>>(),
                ),
                // Keep navigation available regardless of the query.
                Row::Buttons(a, b) => {
                    filtered.push(Row::Buttons(a, b));
                    continue;
                }
                _ => Vec::new(),
            };
            if !visible.is_empty() {
                // Emit a section heading only when its first matching option is found.
                if let Some(key) = pending_header.take() {
                    filtered.push(Row::Header(key));
                }
                filtered.extend(visible);
            }
        }
        filtered
    }

    /// Browse mods: what the registry offers this game, by the search box.
    pub(super) fn mod_browser_rows(&self) -> Vec<Row> {
        use crate::mod_browser::Status;
        let b = &self.mod_browser;
        match &b.status {
            Status::Idle | Status::Loading => {
                return vec![Row::Note(lang::get("horizon.mods.browse.loading"))];
            }
            Status::Failed(why) => {
                return vec![Row::Note(lang::tr("horizon.mods.browse.failed", &[why]))];
            }
            Status::Ready => {}
        }
        let found = b.found(&self.settings_search.value);
        if found.is_empty() {
            return vec![Row::Note(lang::get("horizon.mods.browse.none"))];
        }
        let mut rows = Vec::new();
        for i in found {
            let l = &b.listings[i];
            let mut label = Text::literal(format!("{} {}", l.name, l.version));
            if l.has_update() {
                label = label.append(tr("horizon.mods.browse.has_update"));
            } else if l.installed.is_some() {
                label = label.append(tr("horizon.mods.browse.is_installed"));
            }
            rows.push(Row::Buttons(
                button(0.0, 0.0, 310.0, label, Act::ModProject(i)),
                None,
            ));
            rows.extend(wrap(&l.summary, 64).into_iter().take(1).map(Row::Note));
        }
        rows
    }
    /// A registry project's page: what it is, Install or Update, its description and
    /// changelog. An installed mod is on already: the install turned it on.
    pub(super) fn mod_project_rows(&self) -> Vec<Row> {
        let b = &self.mod_browser;
        let Some(l) = b.listing(&self.mod_project) else {
            return vec![Row::Note(lang::get("horizon.mods.browse.none"))];
        };
        let mut rows = vec![Row::Note(format!("{} {}", l.name, l.version))];
        let by = [
            lang::tr("horizon.mods.browse.by", &[&l.authors.join(", ")]),
            l.license.clone(),
            l.published.clone(),
        ];
        let by: Vec<&str> = by
            .iter()
            .map(String::as_str)
            .filter(|t| !t.is_empty())
            .collect();
        rows.push(Row::Note(by.join(" · ")));
        let labels: Vec<&str> = l
            .categories
            .iter()
            .chain(&l.tags)
            .map(String::as_str)
            .collect();
        if !labels.is_empty() {
            rows.push(Row::Note(labels.join(", ")));
        }
        let installing = b.installing.as_deref() == Some(l.id.as_str());
        let install = match (&l.installed, installing) {
            (_, true) => inactive(button(
                0.0,
                0.0,
                150.0,
                tr("horizon.mods.browse.installing"),
                Act::None,
            )),
            (None, false) => button(
                0.0,
                0.0,
                150.0,
                tr("horizon.mods.browse.install"),
                Act::InstallMod,
            ),
            (Some(_), false) if l.has_update() => button(
                0.0,
                0.0,
                150.0,
                tr("horizon.mods.browse.update"),
                Act::InstallMod,
            ),
            (Some(_), false) => inactive(button(
                0.0,
                0.0,
                150.0,
                tr("horizon.mods.browse.installed"),
                Act::None,
            )),
        };
        let page = button(
            0.0,
            0.0,
            150.0,
            tr("horizon.mods.browse.open_page"),
            Act::OpenModPage,
        );
        rows.push(Row::Buttons(install, Some(page)));
        if let Some((message, _)) = &b.message {
            rows.extend(wrap(message, 64).into_iter().map(Row::Note));
        }
        let description = crate::mod_browser::plain_lines(if l.description.is_empty() {
            &l.summary
        } else {
            &l.description
        });
        rows.extend(
            description
                .iter()
                .flat_map(|line| wrap(line, 64))
                .map(Row::Note),
        );
        let changelog = crate::mod_browser::plain_lines(&l.changelog);
        if !changelog.is_empty() {
            rows.push(Row::Heading("horizon.mods.browse.changelog".into()));
            rows.extend(
                changelog
                    .iter()
                    .flat_map(|line| wrap(line, 64))
                    .map(Row::Note),
            );
        }
        rows
    }
    /// A native mod's keybind row (`Act::ModKey` + `Act::ResetModKey`), sharing
    /// binding lookup, formatting, conflict highlighting, and capture state
    /// between Options > Controls > Key Binds and the mod's Config page.
    pub(super) fn mod_key_row(
        &self,
        s: &Settings,
        i: usize,
        k: usize,
    ) -> Option<(Text, Widget, Widget)> {
        let m = s.mods.installed.get(i)?;
        let mapping = m.native.as_ref()?.mappings.get(k)?;
        let (key, modifiers) = s.mods.binding(
            &m.id,
            &mapping.id,
            (mapping.key.as_str(), mapping.modifiers),
        );
        let at_default = key == mapping.key && modifiers == mapping.modifiers;
        let mut message = binding_text(&key, modifiers);
        if !key_conflicts(
            s,
            &m.id,
            &mapping.id,
            &key,
            modifiers,
            mapping.context,
            at_default,
        )
        .is_empty()
        {
            message = Text::literal("[ ")
                .append(message.with_color(text::WHITE))
                .append(" ]")
                .with_color(text::YELLOW);
        }
        if self.selected_key == Some(MOD_KEY) && self.selected_mod_key == Some((i, k)) {
            message = Text::literal("> ")
                .append(message.with_style(&Style {
                    color: Some(text::WHITE),
                    underlined: Some(true),
                    ..Style::default()
                }))
                .append(" <")
                .with_color(text::YELLOW);
        }
        let change = button(0.0, 0.0, 75.0, message, Act::ModKey(i, k));
        let reset = button(0.0, 0.0, 50.0, tr("controls.reset"), Act::ResetModKey(i, k));
        let reset = if at_default { inactive(reset) } else { reset };
        Some((tr(&mapping.label), change, reset))
    }
    /// A native mod's page: its name, its keys as Key Binds rows (the
    /// player's choice, else the default), then its buttons.
    pub(super) fn native_rows(&self, s: &Settings, i: usize) -> Vec<Row> {
        let Some(m) = s.mods.installed.get(i) else {
            return Vec::new();
        };
        let mut rows = vec![Row::Note(m.title.clone())];
        let Some(page) = &m.native else {
            return rows;
        };
        for k in 0..page.mappings.len() {
            if let Some((label, change, reset)) = self.mod_key_row(s, i, k) {
                rows.push(Row::Key {
                    label,
                    change,
                    reset,
                });
            }
        }
        let visible = page.visible_settings();
        // Settings sharing a category draw under one heading, even when registrations
        // interleave categories: groups in first-appearance order, registration order
        // within each, uncategorized settings headingless where they first appear. `j`
        // stays the setting's index in the page, whatever order its row draws in.
        let mut categories: Vec<Option<&str>> = Vec::new();
        for (setting, &shown) in page.settings.iter().zip(&visible) {
            if !shown {
                continue;
            }
            let category = setting.category.as_deref();
            if !categories.contains(&category) {
                categories.push(category);
            }
        }
        for group in categories {
            if let Some(category) = group {
                rows.push(Row::Heading(category.to_owned()));
            }
            for ((j, setting), &shown) in page.settings.iter().enumerate().zip(&visible) {
                if !shown || setting.category.as_deref() != group {
                    continue;
                }
                let field = |k: usize, value: &str, max_len: usize, w: f32| Widget {
                    x: 0.0,
                    y: 0.0,
                    w,
                    h: 20.0,
                    kind: WKind::Field {
                        value: value.to_owned(),
                        max_len,
                        act: Act::NativeField(i, j, k),
                        message: tr(&setting.label).plain(),
                    },
                    list: false,
                    row: 0,
                };
                match &setting.value {
                    crate::mod_list::NativeSettingValue::Text { value, max_len } => {
                        rows.push(Row::Field {
                            label: Some(tr(&setting.label)),
                            field: field(0, value, *max_len, 150.0),
                            remove: None,
                        });
                        continue;
                    }
                    crate::mod_list::NativeSettingValue::TextList {
                        values,
                        max_len,
                        most,
                    } => {
                        rows.push(Row::Heading(setting.label.clone()));
                        for (k, value) in values.iter().enumerate() {
                            let remove = Text::literal("x");
                            rows.push(Row::Field {
                                label: None,
                                field: field(k, value, *max_len, 285.0),
                                remove: Some(button(
                                    0.0,
                                    0.0,
                                    20.0,
                                    remove,
                                    Act::NativeRemove(i, j, k),
                                )),
                            });
                        }
                        let add = button(0.0, 0.0, 310.0, Text::literal("+"), Act::NativeAdd(i, j));
                        let add = if values.len() < *most {
                            add
                        } else {
                            inactive(add)
                        };
                        rows.push(Row::Buttons(add, None));
                        continue;
                    }
                    _ => {}
                }
                let widget = match (&setting.value, u16::try_from(i), u16::try_from(j)) {
                    (crate::mod_list::NativeSettingValue::Range { .. }, Ok(i), Ok(j)) => Widget {
                        x: 0.0,
                        y: 0.0,
                        w: 310.0,
                        h: 20.0,
                        kind: WKind::Slider {
                            label: mod_setting_label(setting),
                            value: setting.value.fraction(),
                            opt: Opt::ModSetting(i, j),
                        },
                        list: false,
                        row: 0,
                    },
                    _ => button(
                        0.0,
                        0.0,
                        310.0,
                        mod_setting_label(setting),
                        Act::NativeSetting(i, j),
                    ),
                };
                rows.push(Row::Buttons(widget, None));
            }
        }
        rows
    }

    pub(super) fn list_rows(&self, s: &Settings) -> Vec<Row> {
        match self.page() {
            Page::SplitSetup => Vec::new(),
            Page::Horizon => self.horizon_rows(s),
            Page::Agent => {
                let mut rows = vec![Row::Buttons(
                    self.extra_button(s, crate::extras::Item::AgentControl),
                    Some(button(
                        0.0,
                        0.0,
                        150.0,
                        tr("horizon.agent.copy_details"),
                        Act::CopyAgentDetails,
                    )),
                )];
                rows.push(Row::Buttons(
                    button(
                        0.0,
                        0.0,
                        150.0,
                        tr(if self.agent_recording {
                            "horizon.agent.record_stop"
                        } else {
                            "horizon.agent.record_session"
                        }),
                        Act::ToggleRecording,
                    ),
                    Some(button(
                        0.0,
                        0.0,
                        150.0,
                        tr("horizon.agent.export_repro"),
                        Act::ExportRepro,
                    )),
                ));
                rows.push(Row::Buttons(
                    self.extra_button(s, crate::extras::Item::ReproKeys),
                    None,
                ));
                rows.extend(self.agent_status.iter().cloned().map(Row::Note));
                rows
            }
            Page::Video => {
                // Vanilla's VideoSettingsScreen as vanilla lays it out. No menu opens it (Video
                // Settings... opens the graphics screen, which has all of it); it stays for
                // `horizon-ctl options video-vanilla` and the tests that pin vanilla's screen.
                let mut rows = vec![Row::Header("options.video.display.header")];
                rows.push(Row::Big(Opt::ExclusiveMode));
                rows.extend(pairs(&[
                    Opt::MaxFps,
                    Opt::Vsync,
                    Opt::InactivityFps,
                    Opt::GuiScale,
                    Opt::Fullscreen,
                    Opt::ExclusiveFullscreen,
                    Opt::Gamma,
                    Opt::GraphicsBackend,
                ]));
                rows.push(Row::Header("options.video.quality.header"));
                rows.push(Row::Big(Opt::Preset));
                rows.extend(pairs(&[
                    Opt::BiomeBlend,
                    Opt::RenderDistance,
                    Opt::ChunkBuilder,
                    Opt::SimulationDistance,
                    Opt::SmoothLighting,
                    Opt::Clouds,
                    Opt::Particles,
                    Opt::Mipmaps,
                    Opt::EntityShadows,
                    Opt::EntityDistance,
                    Opt::MenuBlur,
                    Opt::CloudRange,
                    Opt::CutoutLeaves,
                    Opt::ImprovedTransparency,
                    Opt::TextureFiltering,
                    Opt::MaxAnisotropy,
                    Opt::WeatherRadius,
                ]));
                rows.push(Row::Header("options.video.preferences.header"));
                rows.extend(pairs(&[
                    Opt::Autosave,
                    Opt::Vignette,
                    Opt::AttackIndicator,
                    Opt::ChunkFade,
                    Opt::BetterGrass,
                ]));
                self.filter_option_rows(rows)
            }
            Page::Sound => {
                // SoundOptionsScreen, without Audio Device: Horizon opens the
                // output device itself and cannot switch it.
                let mut rows = vec![Row::Big(Opt::Volume(0))];
                let others: Vec<Opt> = (1..SOUND_SOURCES.len()).map(Opt::Volume).collect();
                rows.extend(pairs(&others));
                rows.extend(pairs(&[Opt::ShowSubtitles, Opt::DirectionalAudio]));
                rows.extend(pairs(&[Opt::MusicFrequency, Opt::MusicToast]));
                rows.push(Row::Big(Opt::SoundDevice));
                // Horizon's music page (an extra): the built-in tracks, by
                // situation, once it is on in Horizon Extras.
                if s.extras.music_page {
                    rows.push(Row::Buttons(
                        button(
                            0.0,
                            0.0,
                            310.0,
                            tr("horizon.pages.open.music"),
                            Act::Push(Page::Music),
                        ),
                        None,
                    ));
                }
                rows
            }
            Page::Music => {
                if self.music_groups.is_empty() {
                    return vec![Row::Header("horizon.pages.music.empty")];
                }
                let mut rows = Vec::new();
                for group in &self.music_groups {
                    rows.push(Row::Heading(group.label.clone()));
                    for track in &group.tracks {
                        // Left: the track, played now. Right: whether its pool
                        // still picks it (vanilla until one is turned off).
                        let on = !s.extras.music_off.contains(&track.id);
                        let play = button(
                            0.0,
                            0.0,
                            150.0,
                            Text::literal(track_name(&track.id).to_owned()),
                            Act::PlayMusicTrack(track.event.clone(), track.id.clone()),
                        );
                        let toggle = button(
                            0.0,
                            0.0,
                            150.0,
                            on_off(on),
                            Act::MusicTrackOn(track.id.clone(), on),
                        );
                        rows.push(Row::Buttons(play, Some(toggle)));
                    }
                }
                rows
            }
            Page::Skin => {
                // SkinCustomizationScreen: the seven layers, then Main Hand.
                let mut opts: Vec<Opt> = (0..MODEL_PART_KEYS.len()).map(Opt::ModelPart).collect();
                // Horizon's own: the outer layer as real pixels, not one box.
                opts.push(Opt::SkinLayers3d);
                opts.push(Opt::MainHand);
                pairs(&opts)
            }
            Page::Online => {
                // OnlineOptionsScreen without the Xbox and friends-list parts.
                let mut rows = vec![Row::Header("options.online.friends.header")];
                rows.extend(pairs(&[Opt::InGameNotification, Opt::SharePresence]));
                rows.push(Row::Header("options.online.servers.header"));
                rows.push(Row::Big(Opt::AllowServerListing));
                rows.push(Row::Header("options.online.realms.header"));
                rows.push(Row::Big(Opt::RealmsNotifications));
                rows
            }
            Page::Controls => {
                let mut rows = vec![Row::Buttons(
                    button(
                        0.0,
                        0.0,
                        150.0,
                        tr("options.mouse_settings"),
                        Act::Push(Page::Mouse),
                    ),
                    Some(button(
                        0.0,
                        0.0,
                        150.0,
                        tr("controls.keybinds"),
                        Act::Push(Page::KeyBinds),
                    )),
                )];
                let controls = vanilla_control_options();
                rows.extend(pairs(&controls));
                // Horizon's macOS-only Shift-scroll fix (MC-266429), after
                // vanilla's rows and off by default. A whole row: the caption
                // is long in every language.
                if horizon_extras() && cfg!(target_os = "macos") {
                    rows.push(Row::Big(Opt::MacosShiftHotbarScrollFix));
                }
                // Horizon's controller page, after vanilla's rows.
                // The touch editor only where it can open: in a world, on
                // Android or once touch has been used. Elsewhere the
                // Controller button keeps its full width.
                if self.touch_editor_available {
                    rows.push(Row::Buttons(
                        button(
                            0.0,
                            0.0,
                            150.0,
                            tr("horizon.pages.open.controller"),
                            Act::Push(Page::Controller),
                        ),
                        Some(button(
                            0.0,
                            0.0,
                            150.0,
                            tr("horizon.touch.editor"),
                            Act::TouchEditor,
                        )),
                    ));
                } else {
                    rows.push(Row::Buttons(
                        button(
                            0.0,
                            0.0,
                            310.0,
                            tr("horizon.pages.open.controller"),
                            Act::Push(Page::Controller),
                        ),
                        None,
                    ));
                }
                self.filter_option_rows(rows)
            }
            Page::Mouse => pairs(MOUSE_OPTIONS),
            Page::Chat => pairs(&[
                Opt::ChatVisibility,
                Opt::ChatColors,
                Opt::ChatLinks,
                Opt::ChatLinksPrompt,
                Opt::ChatOpacity,
                Opt::TextBackgroundOpacity,
                Opt::ChatScale,
                Opt::ChatLineSpacing,
                Opt::ChatWidth,
                Opt::ChatHeightFocused,
                Opt::ChatHeightUnfocused,
                Opt::Narrator,
                Opt::AutoSuggestions,
                Opt::HideMatchedNames,
                Opt::ReducedDebugInfo,
                Opt::OnlySecureChat,
                Opt::SaveChatDrafts,
            ]),
            Page::Accessibility => {
                let mut rows = vec![Row::Buttons(
                    option_widget(s, Opt::Narrator, 0.0, 0.0, 150.0),
                    Some(button(
                        0.0,
                        0.0,
                        150.0,
                        tr("options.controls"),
                        Act::Push(Page::Controls),
                    )),
                )];
                rows.extend(pairs(&ACCESSIBILITY_OPTIONS[1..]));
                rows
            }
            Page::Font => pairs(&[Opt::ForceUnicode, Opt::JapaneseGlyphs]),
            Page::ModBrowser => self.mod_browser_rows(),
            Page::ModProject => self.mod_project_rows(),
            Page::NativeMod(i) => self.native_rows(s, i),
            _ => Vec::new(),
        }
    }
    /// `OptionsList.addHeader` (and `KeyBindsList.CategoryEntry`): a section
    /// heading of a list (`Row::Header`, `Row::Heading`), at `y` — a
    /// focusable text widget, centred, 18 tall with its top padding.
    pub(super) fn heading_row(
        &self,
        out: &mut Vec<Widget>,
        label: Text,
        y: &mut f32,
        w: f32,
        top: f32,
    ) {
        let padding = if *y + self.scroll <= top + 2.0 {
            0.0
        } else {
            18.0
        };
        let label = label.with_style(&Style {
            bold: Some(true),
            underlined: Some(true),
            ..Style::default()
        });
        out.push(Widget {
            x: 0.0,
            y: *y + 2.0 + padding,
            w,
            // The widget's rect: 4 pixels of padding round the 9-tall text.
            h: 17.0,
            kind: WKind::Header { text: label },
            list: false,
            row: 0,
        });
        *y += padding + 18.0;
    }
    /// The page's list as the narrator reads it: Language's
    /// `ObjectSelectionList` ("Selected: <language>"), or the
    /// `ContainerObjectSelectionList` the rows' widgets belong to, with the row
    /// under the mouse (`getEntryAtPosition`: within the row's width).
    pub(super) fn narrate_list(
        &self,
        widgets: &[Widget],
        key: u64,
        (top, bottom): (f32, f32),
        w: f32,
        cursor: (f32, f32),
    ) {
        use crate::widgets::{ListKind, Narratable, Row as Narrated};
        let rect = [0.0, top, w, bottom - top];
        let in_list = cursor.1 >= top && cursor.1 < bottom;
        if self.page() == Page::Language {
            crate::widgets::narratable(|| {
                let rows: Vec<(&Widget, &Text, bool)> = widgets
                    .iter()
                    .filter_map(|wd| match &wd.kind {
                        WKind::LanguageRow {
                            label, selected, ..
                        } => Some((wd, label, *selected)),
                        _ => None,
                    })
                    .collect();
                let narrated = |(wd, label, _): &(&Widget, &Text, bool)| {
                    Narrated::new(
                        wd.row,
                        Text::translate("narrator.select", &[(*label).clone()]).plain(),
                    )
                };
                let hovered = rows
                    .iter()
                    .find(|(wd, ..)| in_list && ui::hovered(cursor, wd.x, wd.y, wd.w, wd.h));
                let selected = rows.iter().find(|(_, _, selected)| *selected);
                Narratable::list(
                    ListKind::Object,
                    rows.len(),
                    hovered.map(narrated),
                    selected.map(narrated),
                    rect,
                )
                .key(key)
            });
            return;
        }
        // OptionsList rows are 310 wide, KeyBindsList's 340.
        let half = if self.page() == Page::KeyBinds {
            170.0
        } else {
            155.0
        };
        let hovered_row = (in_list && (cursor.0 - (w / 2.0).floor()).abs() < half)
            .then(|| {
                self.row_bands
                    .iter()
                    .position(|[a, b]| cursor.1 >= *a && cursor.1 < *b)
            })
            .flatten();
        crate::widgets::narratable(|| {
            Narratable::container_list(self.row_bands.len(), hovered_row, rect).key(key)
        });
    }
}
