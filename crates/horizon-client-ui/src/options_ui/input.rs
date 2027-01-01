use super::*;

impl OptionsUi {
    /// Mouse press/drag. Returns events for the game.
    pub fn click(
        &mut self,
        s: &mut Settings,
        atlas: &HudAtlas,
        x: f32,
        y: f32,
        size: (f32, f32),
        framebuffer: [i32; 2],
        drag: bool,
        right: bool,
    ) -> Vec<Event> {
        let events = self.click_unrevised(s, atlas, x, y, size, framebuffer, drag, right);
        // A click that changed nothing the layout reads (an empty spot, a
        // focus move) keeps the built layout.
        if !events.is_empty() {
            self.relayout();
        }
        events
    }
    /// `click` without the layout revision: the events it answered with say
    /// whether the layout's inputs moved.
    pub(super) fn click_unrevised(
        &mut self,
        s: &mut Settings,
        atlas: &HudAtlas,
        x: f32,
        y: f32,
        size: (f32, f32),
        framebuffer: [i32; 2],
        drag: bool,
        right: bool,
    ) -> Vec<Event> {
        if self.resource_error.is_some() {
            if !drag
                && !right
                && ui::hovered((x, y), size.0 / 2.0 - 100.0, size.1 - 28.0, 200.0, 20.0)
            {
                self.resource_error = None;
                self.resource_error_title = None;
                return vec![Event::ButtonClick];
            }
            return Vec::new();
        }
        if self.page() == Page::SplitSetup {
            use crate::split_ui::Click;
            if right {
                return Vec::new();
            }
            self.split_setup.on = s.extras.splitscreen;
            return match self.split_setup.click((x, y), size, drag) {
                Click::Nothing => Vec::new(),
                Click::Pressed => vec![Event::ButtonClick],
                Click::Switch => {
                    crate::extras::Item::Splitscreen.cycle(&mut s.extras, false);
                    vec![Event::ButtonClick, Event::Changed]
                }
                Click::Done => {
                    let mut events = vec![Event::ButtonClick];
                    events.extend(self.back(s));
                    events
                }
            };
        }
        if self.page() == Page::SplitProfiles {
            use crate::split_profiles::Click;
            if right || drag {
                return Vec::new();
            }
            return match self.split_profiles.click(atlas, (x, y), size) {
                Click::Nothing => Vec::new(),
                Click::Pressed => vec![Event::ButtonClick],
                Click::Done => {
                    let mut events = vec![Event::ButtonClick];
                    events.extend(self.back(s));
                    events
                }
            };
        }
        let touch_relative = self.touch_relative_drag;
        if self.page() == Page::HdrCalibration
            && let Some(c) = &mut self.calibration
        {
            if right {
                return Vec::new();
            }
            let outcome = c.click(&atlas.font, (x, y), size, drag, touch_relative);
            return self.calibration_outcome(s, outcome);
        }
        if self.page() == Page::ControllerRadialName {
            return self.click_radial_name(s, atlas, (x, y), size, drag || right);
        }
        // Waiting on a controller button: a click cancels the wait, on a registered
        // page as on a shell one, and the waiting highlight leaves the layout.
        if !drag && self.selected_pad_action.take().is_some() {
            self.relayout();
            return Vec::new();
        }
        if self.shell().is_some() {
            // Waiting on a key: a mouse button binds, as on Key Binds.
            if self.selected_key.is_some() && !drag {
                let button = if right {
                    winit::event::MouseButton::Right
                } else {
                    winit::event::MouseButton::Left
                };
                return self.bind_mouse(s, button);
            }
            let shift = self.shift;
            let touch_relative = self.touch_relative_drag;
            self.framebuffer = framebuffer;
            self.shell_framebuffers();
            let outputs = self.shell_mut().map_or_else(Vec::new, |shell| {
                shell.touch_relative_drag(touch_relative);
                shell.click(s, (x, y), size, drag, right, shift)
            });
            return self.shell_events(s, outputs);
        }
        if self.page() == Page::Mods {
            let mut events = Vec::new();
            if drag {
                self.mods_page(s, size).drag(y as f64);
                return events;
            }
            if right {
                return events;
            }
            let m = crate::screen_draw::Measure(&atlas.font);
            let screen = self.mods_page(s, size);
            let before = screen.search_focused();
            let (action, sound) = screen.click(&m, x as f64, y as f64);
            if !before && screen.search_focused() {
                self.pack_focus = Instant::now();
            }
            if sound {
                events.push(Event::ButtonClick);
            }
            use crate::mods_screen::Action as Do;
            match action {
                Do::None => {}
                Do::OpenFolder => events.push(Event::OpenModFolder),
                Do::Back => events.extend(self.back(s)),
                Do::Config(i) => {
                    self.push(Page::NativeMod(i));
                    events.push(Event::NativeSettings(i));
                }
                Do::Link(url) => events.push(Event::OpenLink(url)),
                Do::Copy(text) => events.push(Event::CopyText(text)),
            }
            return events;
        }
        if self.page() == Page::Packs {
            let mut events = Vec::new();
            if drag {
                self.packs(atlas, size).drag(y as f64);
                return events;
            }
            if right {
                return events;
            }
            let m = crate::screen_draw::Measure(&atlas.font);
            let p = self.packs(atlas, size);
            if p.button_at(&m, x as f64, y as f64) {
                events.push(Event::ButtonClick);
            }
            let before = p.search_focused();
            let action = p.click(&m, x as f64, y as f64);
            if !before && p.search_focused() {
                self.pack_focus = Instant::now();
            }
            match action {
                crate::pack_screen::Action::Import(paths) => match self.data_pack_dir.clone() {
                    // The Data Packs screen copies into its own folder; its watcher
                    // lists what arrived.
                    Some(dir) => {
                        let outcome = crate::packs::import_dropped(
                            &paths,
                            &dir,
                            &crate::packs::DirectoryValidator::game(),
                        );
                        self.show_drop_outcome(&outcome);
                    }
                    None => events.push(Event::ImportPacks(paths)),
                },
                crate::pack_screen::Action::OpenFolder => events.push(match &self.data_pack_dir {
                    Some(dir) => Event::OpenDataPackFolder(dir.clone()),
                    None => Event::OpenPackFolder,
                }),
                crate::pack_screen::Action::Done => events.extend(self.back(s)),
                crate::pack_screen::Action::BrowsePick(i) => {
                    events.push(Event::DownloadPack(i));
                }
                crate::pack_screen::Action::Options(id) => self.open_pack_options(&id),
                crate::pack_screen::Action::None => {}
            }
            return events;
        }
        let layout = self.built_layout(s, size.0, size.1);
        let (widgets, top, bottom, content) = layout.parts();
        self.size = size;
        self.framebuffer = framebuffer;
        let mut events = Vec::new();
        if !drag
            && matches!(
                self.page(),
                Page::Video | Page::Controls | Page::KeyBinds | Page::ModBrowser
            )
        {
            let search = &mut self.settings_search;
            search.focused = ui::hovered((x, y), search.x, search.y, search.width, search.height);
            if search.focused {
                self.focus = Some(FocusId::Search);
                self.focus_from_keyboard = false;
                self.can_change_value = false;
                search.click(atlas, x, false, false);
                self.scroll = 0.0;
                events.push(Event::ButtonClick);
                return events;
            }
        }
        if !drag && self.page() == Page::Language {
            let search = &mut self.language_search;
            search.focused = ui::hovered((x, y), search.x, search.y, search.width, search.height);
            if search.focused {
                self.focus = Some(FocusId::Search);
                self.focus_from_keyboard = false;
                self.can_change_value = false;
                search.click(atlas, x, false, false);
                self.scroll = 0.0;
                return events;
            }
        }
        if drag {
            if self.native_drag
                && let Some(edit) = self.focused_box()
            {
                edit.drag_to(atlas, x);
                return events;
            }
            if let Some(previous_y) = self.scrollbar_drag_y {
                if let Some((_, thumb)) = ui::scrollbar_thumb(top, bottom, content, self.scroll) {
                    let max = content - (bottom - top);
                    self.scroll = if y < top {
                        0.0
                    } else if y > bottom {
                        max
                    } else {
                        self.scroll + (y - previous_y) * max / (bottom - top - thumb)
                    };
                    self.clamp_scroll(top, bottom, content);
                    self.scrollbar_drag_y = Some(y);
                } else {
                    self.scrollbar_drag_y = None;
                }
                return events;
            }
            if let Some(opt) = self.dragging
                && let Some(wd) = widgets
                    .iter()
                    .find(|wd| matches!(&wd.kind, WKind::Slider { opt: o, .. } if *o == opt))
            {
                let raw = ui::slider_value(wd.x, wd.w, x);
                let v = if self.touch_relative_drag {
                    match self.touch_slider_grab {
                        Some((grabbed, offset)) if grabbed == opt => (raw - offset).clamp(0.0, 1.0),
                        _ => raw,
                    }
                } else {
                    raw
                };
                self.slider_value = Some((opt, v, Instant::now()));
                drag_slider(opt, s, v, &mut events);
            }
            return events;
        }
        // Key Binds: a mouse button pressed while waiting binds it.
        if self.selected_key.is_some() {
            let button = if right {
                winit::event::MouseButton::Right
            } else {
                winit::event::MouseButton::Left
            };
            return self.bind_mouse(s, button);
        }
        // AbstractWidget accepts only the primary button. Rebinding above
        // accepts other mouse buttons, but is not a widget activation.
        if right {
            return events;
        }
        if ui::scrollbar_thumb(top, bottom, content, self.scroll).is_some()
            && ui::hovered((x, y), self.scrollbar_x(size.0), top, 6.0, bottom - top)
        {
            self.scrollbar_drag_y = Some(y);
            return events;
        }
        for (wd_idx, wd) in widgets.iter().enumerate() {
            if !ui::hovered((x, y), wd.x, wd.y, wd.w, wd.h) {
                continue;
            }
            if wd.list && (y < top || y >= bottom) {
                continue;
            }
            // AbstractWidget.mouseClicked rejects inactive buttons before the
            // container can focus them.
            if matches!(&wd.kind, WKind::Button { active: false, .. }) {
                return events;
            }
            // A click focuses the widget for its highlight only: vanilla's wheel
            // steps a keyboard-focused widget from anywhere, not a clicked one.
            let had_focus = self.focus == Some(focus_id(wd_idx, wd));
            self.focus = Some(focus_id(wd_idx, wd));
            self.focus_from_keyboard = false;
            match &wd.kind {
                WKind::Button {
                    active: true, act, ..
                } => {
                    self.can_change_value = false;
                    events.push(Event::ButtonClick);
                    self.activate_button(s, act, self.shift, framebuffer, &mut events);
                }
                WKind::Slider { opt, value, .. } => {
                    self.can_change_value = true;
                    self.dragging = Some(*opt);
                    let raw = ui::slider_value(wd.x, wd.w, x);
                    let v = if self.touch_relative_drag {
                        if drag {
                            match self.touch_slider_grab {
                                Some((grabbed, offset)) if grabbed == *opt => {
                                    (raw - offset).clamp(0.0, 1.0)
                                }
                                _ => *value,
                            }
                        } else {
                            self.touch_slider_grab = Some((*opt, raw - *value));
                            *value
                        }
                    } else {
                        raw
                    };
                    self.slider_value = Some((*opt, v, Instant::now()));
                    drag_slider(*opt, s, v, &mut events);
                }
                WKind::Field { .. } => {
                    self.can_change_value = false;
                    if !had_focus {
                        self.native_box = None;
                    }
                    self.sync_field(s);
                    let shift = self.shift;
                    if let Some(edit) = self.focused_box() {
                        [edit.x, edit.y, edit.width, edit.height] = [wd.x, wd.y, wd.w, wd.h];
                        // An unfocused field shows its start: the press lands in what is shown.
                        if !had_focus {
                            edit.key(winit::keyboard::KeyCode::Home, false, false);
                        }
                        edit.click(atlas, x, shift, false);
                        self.native_drag = true;
                    }
                }
                WKind::LanguageRow { code, .. } => {
                    self.can_change_value = false;
                    if self.language_choice.as_deref() == Some(code.as_str()) {
                        events.extend(self.back(s));
                    } else {
                        self.language_choice = Some(code.clone());
                        self.relayout();
                    }
                }
                _ => {}
            }
            break;
        }
        events
    }
    pub(super) fn activate_button(
        &mut self,
        s: &mut Settings,
        act: &Act,
        shift: bool,
        framebuffer: [i32; 2],
        events: &mut Vec<Event>,
    ) {
        match act {
            Act::Push(p) => {
                if *p == Page::ShaderPacks {
                    // The pack list, and the picked pack's own settings with it.
                    events.push(Event::ListShaderPacks);
                    s.shader_options = None;
                    events.push(Event::OpenShaderOptions);
                }
                if *p == Page::Music {
                    events.push(Event::ListMusicTracks);
                }
                if *p == Page::ModBrowser {
                    events.push(Event::BrowseMods);
                }
                self.push(*p)
            }
            Act::Done => events.extend(self.back(s)),
            Act::Cycle(opt) => {
                events.extend(self.cycle_option(s, *opt, shift, framebuffer));
            }
            Act::Extra(item) => {
                if let Some(name) = item.key_name() {
                    self.selected_key = Some(name);
                } else {
                    item.cycle(&mut s.extras, shift);
                    events.push(Event::Changed);
                }
            }
            Act::PlayMusicTrack(event, track) => {
                events.push(Event::PlayMusicTrack(event.clone(), track.clone()));
            }
            Act::MusicTrackOn(track, was_on) => {
                s.extras
                    .music_off
                    .retain(|off| off.as_str() != track.as_str());
                if *was_on {
                    s.extras.music_off.push(track.clone());
                }
                events.push(Event::Changed);
            }
            Act::Key(name) => self.selected_key = Some(*name),
            Act::ResetKey(name) => {
                s.bind_key(name, KeyBinds::default_of(name));
                events.push(Event::Changed);
            }
            Act::ResetKeys => {
                s.reset_bindings();
                s.mods.keys.clear();
                events.push(Event::Changed);
            }
            Act::ModKey(i, k) => {
                self.selected_key = Some(MOD_KEY);
                self.selected_mod_key = Some((*i, *k));
                self.pending_mod_key = None;
            }
            Act::ResetModKey(i, k) => {
                if let Some((id, mapping)) = mod_mapping(s, *i, *k) {
                    s.mods.reset_binding(&id, &mapping);
                    events.push(Event::Changed);
                }
            }
            Act::NativeAdd(..) | Act::NativeRemove(..) => {
                events.extend(self.change_list(s, act));
            }
            Act::NativeField(..) => {}
            Act::NativeSetting(i, j) => {
                let setting = s
                    .mods
                    .installed
                    .get_mut(*i)
                    .and_then(|m| m.native.as_mut())
                    .and_then(|page| page.settings.get_mut(*j));
                if let Some(setting) = setting {
                    setting.value.click();
                    events.push(Event::NativeSetting(*i, *j));
                }
            }
            Act::ModProject(i) => {
                if let Some(listing) = self.mod_browser.listings.get(*i) {
                    self.mod_project = listing.id.clone();
                    self.push(Page::ModProject);
                }
            }
            Act::InstallMod => {
                self.mod_browser.message = None;
                events.push(Event::InstallMod(self.mod_project.clone()));
            }
            Act::OpenModPage => {
                if let Some(l) = self.mod_browser.listing(&self.mod_project) {
                    events.push(Event::OpenModPage(l.page.clone()));
                }
            }
            Act::AccessibilityHelp => events.push(Event::AccessibilityHelp),
            Act::Credits => events.push(Event::Credits),
            Act::TouchEditor => events.push(Event::TouchEditor),
            Act::CopyAgentDetails => events.push(Event::CopyAgentDetails),
            Act::ToggleRecording => events.push(Event::ToggleRecording),
            Act::ExportRepro => events.push(Event::ExportRepro),
            Act::None => {}
        }
    }
    /// Where a slider's handle sits: its own position while held (or until
    /// a delayed one applies), else the option's stepped value.
    pub(super) fn slider_shown(&self, opt: Opt, value: f32) -> f32 {
        match self.slider_value {
            Some((o, v, at)) if o == opt && slider_unsnapped(o, self.dragging == Some(o), at) => v,
            _ => value,
        }
    }
    pub fn release(&mut self) -> Vec<Event> {
        self.scrollbar_drag_y = None;
        self.native_drag = false;
        if let Some(p) = &mut self.pack_screen {
            p.release();
        }
        if let Some(p) = &mut self.mods_screen {
            p.release();
        }
        // AbstractSliderButton suppresses the press sound and plays once on
        // release, even if the pointer has left the widget or its value stayed.
        let slider = self.dragging.take().is_some();
        self.touch_slider_grab = None;
        let shell_slider = self.shell_mut().and_then(|shell| shell.release());
        let calibration_slider = self.calibration.as_mut().is_some_and(|c| c.release());
        let split_drop = self.split_setup.release();
        if slider || shell_slider.is_some() || calibration_slider {
            let mut events = vec![Event::ButtonClick, Event::Changed];
            // What the screen does once a drag ends: a shader pack's option is saved, and the
            // pack rebuilt, once per drag.
            let done = shell_slider.into_iter().flatten();
            events.extend(done.filter_map(|output| match output {
                shell::Output::Event(event) => Some(event),
                _ => None,
            }));
            events
        } else if split_drop {
            vec![Event::ButtonClick]
        } else {
            Vec::new()
        }
    }
    pub fn scroll(&mut self, s: &Settings, size: (f32, f32), amount: f32) {
        let layout = self.built_layout(s, size.0, size.1);
        let (_, top, bottom, content) = layout.parts();
        self.scroll -= amount * 18.0;
        self.clamp_scroll(top, bottom, content);
        self.relayout();
    }
    /// `CycleButton.cycleValue` on an option, then what the option changes:
    /// the preset's values, High Contrast's built-in pack.
    pub(super) fn cycle_option(
        &mut self,
        s: &mut Settings,
        opt: Opt,
        back: bool,
        framebuffer: [i32; 2],
    ) -> Vec<Event> {
        let mut events = Vec::new();
        opt.cycle(s, back, framebuffer);
        if opt == Opt::ReducedDebugInfo {
            events.push(Event::DebugEntriesChanged);
        }
        if opt == Opt::Preset {
            apply_preset(s);
        }
        if opt == Opt::HighContrast && s.sync_high_contrast_pack() {
            // PackSelectionScreen reads the repository each time it opens: the
            // next one starts from this selection.
            self.pack_selection = s.resource_packs.clone();
            self.pack_screen = None;
            events.push(Event::Packs(s.resource_packs.clone()));
        }
        events.push(Event::Changed);
        if opt == Opt::Narrator {
            events.push(Event::Narrator);
        }
        events
    }
    /// The mouse wheel at the cursor. A vanilla list keeps the wheel for itself:
    /// `AbstractContainerWidget` inherits `AbstractScrollArea.mouseScrolled`, which
    /// scrolls and never reaches the list's rows. A cycle button outside a list is
    /// the screen's own child, so it takes the step (`CycleButton.mouseScrolled`: up
    /// goes back). `AbstractSliderButton` does not override it, so a slider outside
    /// a list does nothing.
    ///
    /// **Horizon extra (diverges from Vanilla 26.3, off by default):** "Scroll wheel
    /// changes settings" lets a hovered list row take the step too, and a slider or
    /// cycle button focused by the keyboard (Tab, the arrows, a pad) step on the
    /// wheel wherever the cursor is. Focus left by a click does not count
    /// (`focus_from_keyboard`): honouring it toggled the clicked option on every
    /// later wheel event, from anywhere on the screen, while the list never scrolled.
    pub fn wheel(
        &mut self,
        s: &mut Settings,
        size: (f32, f32),
        cursor: (f32, f32),
        framebuffer: [i32; 2],
        amount: f32,
    ) -> Vec<Event> {
        let events = self.wheel_unrevised(s, size, cursor, framebuffer, amount);
        if !events.is_empty() {
            self.relayout();
        }
        events
    }
    /// `wheel` without the layout revision: a scroll bumps it in `scroll`, and
    /// the events of a setting's step say whether its label moved.
    pub(super) fn wheel_unrevised(
        &mut self,
        s: &mut Settings,
        size: (f32, f32),
        cursor: (f32, f32),
        framebuffer: [i32; 2],
        amount: f32,
    ) -> Vec<Event> {
        self.size = size;
        self.framebuffer = framebuffer;
        if self.resource_error.is_some() {
            return Vec::new();
        }
        self.shell_framebuffers();
        if let Some(shell) = self.shell_mut() {
            let outputs = shell.wheel(s, size, cursor, amount);
            return self.shell_events(s, outputs);
        }
        let plain = self.resource_error.is_none()
            && !(self.pack_screen.is_some() && self.stack.last() == Some(&Page::Packs))
            && self.stack.last() != Some(&Page::Mods);
        if !plain {
            self.scroll_at(s, size, cursor, amount);
            return Vec::new();
        }
        let extra = s.extras.wheel_cycles_settings;
        // The extra: a keyboard-focused slider or cycle button intercepts the
        // wheel before hover detection (see doc-comment above). A click focuses
        // its widget for the highlight too, and the wheel must not act on that:
        // it would toggle the clicked option from anywhere on the screen and the
        // list would never scroll.
        if extra && amount != 0.0 && self.focus_from_keyboard {
            let layout = self.built_layout(s, size.0, size.1);
            let (widgets, _, _, _) = layout.parts();
            match &self.focus {
                Some(FocusId::Slider(opt)) => {
                    let opt = *opt;
                    let width = widgets
                        .iter()
                        .find(|wd| matches!(&wd.kind, WKind::Slider { opt: o, .. } if *o == opt))
                        .map_or(150.0, |wd| wd.w);
                    return self.step_slider_option(s, opt, amount > 0.0, width);
                }
                Some(FocusId::Cycle(opt)) => {
                    let opt = *opt;
                    let mut events = vec![Event::ButtonClick];
                    events.extend(self.cycle_option(s, opt, amount > 0.0, framebuffer));
                    return events;
                }
                _ => {}
            }
        }
        enum HoveredControl {
            Cycle(Opt),
            Extra(crate::extras::Item),
        }
        let layout = self.built_layout(s, size.0, size.1);
        let (widgets, top, bottom, _) = layout.parts();
        // A list's row takes the wheel only with the extra on.
        let takes_wheel = |wd: &Widget| {
            ui::hovered(cursor, wd.x, wd.y, wd.w, wd.h)
                && (!wd.list || (extra && cursor.1 >= top && cursor.1 < bottom))
        };
        let hovered = widgets.iter().find_map(|wd| match &wd.kind {
            WKind::Button {
                active: true,
                act: Act::Cycle(opt),
                ..
            } if takes_wheel(wd) => Some(HoveredControl::Cycle(*opt)),
            WKind::Button {
                active: true,
                act: Act::Extra(item),
                ..
            } if takes_wheel(wd) => Some(HoveredControl::Extra(*item)),
            _ => None,
        });
        match hovered {
            Some(HoveredControl::Cycle(opt)) if amount != 0.0 => {
                self.cycle_option(s, opt, amount > 0.0, framebuffer)
            }
            Some(HoveredControl::Extra(item)) if amount != 0.0 => {
                item.cycle(&mut s.extras, amount > 0.0);
                vec![Event::Changed]
            }
            Some(_) => Vec::new(),
            None => {
                self.scroll_at(s, size, cursor, amount);
                Vec::new()
            }
        }
    }
    /// The mouse wheel at the cursor.
    pub fn scroll_at(&mut self, s: &Settings, size: (f32, f32), cursor: (f32, f32), amount: f32) {
        if self.resource_error.is_some() {
            return;
        }
        if let Some(shell) = self.shell_mut() {
            shell.scroll(s, size, amount);
            return;
        }
        if self.page() == Page::Mods {
            if let Some(p) = &mut self.mods_screen {
                p.scroll(cursor.0 as f64, cursor.1 as f64, amount as f64);
            }
            return;
        }
        match &mut self.pack_screen {
            Some(p) if self.stack.last() == Some(&Page::Packs) => {
                p.scroll(cursor.0 as f64, cursor.1 as f64, amount as f64)
            }
            _ => self.scroll(s, size, amount),
        }
    }
    /// `VideoSettingsScreen.mouseScrolled`: with Ctrl held the wheel steps the GUI scale
    /// (auto counts as one past the maximum) and the list goes back to the top.
    pub fn video_wheel_gui_scale(
        &mut self,
        s: &mut Settings,
        framebuffer: [i32; 2],
        amount: f32,
    ) -> Vec<Event> {
        let max = i64::from(crate::window::calculate_scale(
            framebuffer,
            0,
            s.force_unicode,
        ));
        let old = if s.gui_scale == 0 {
            max + 1
        } else {
            i64::from(s.gui_scale)
        };
        let step = i64::from(amount > 0.0) - i64::from(amount < 0.0);
        let new = old + step;
        if new == 0 || new > max {
            return Vec::new();
        }
        s.gui_scale = new as u32;
        self.scroll = 0.0;
        self.relayout();
        vec![Event::Changed]
    }
    /// The Mods screen at this GUI size, made on first use from the installed mods.
    pub fn back(&mut self, s: &mut Settings) -> Vec<Event> {
        self.relayout();
        let mut events = Vec::new();
        // A pack's screen goes back to the one that opened it.
        if self.page() == Page::ShaderOptions
            && let Some(options) = &mut s.shader_options
            && options.path.pop().is_some()
        {
            self.scroll = 0.0;
            return events;
        }
        let page = self.stack.pop().unwrap_or(Page::Main);
        self.scroll = 0.0;
        self.scrollbar_drag_y = None;
        self.dragging = None;
        self.slider_value = None;
        self.selected_key = None;
        self.selected_mod_key = None;
        self.pending_mod_key = None;
        self.selected_pad_action = None;
        self.clear_widget_focus();
        self.settings_search.focused = false;
        self.language_search.focused = false;
        match page {
            Page::PackOptions => {
                let screen = std::mem::take(&mut self.pack_options.screen);
                events.extend(screen.finished());
            }
            Page::ShaderOptions | Page::ShaderPacks => {
                if s.shader_options.as_ref().is_some_and(|o| o.changed) {
                    events.push(Event::ShaderOptions);
                } else {
                    s.shader_options = None;
                }
                events.extend(self.shader.screen.flush_native(s));
            }
            Page::Language => {
                if let Some(code) = self.language_choice.take()
                    && code != s.language
                {
                    s.language = code.clone();
                    events.push(Event::Language(code));
                }
            }
            Page::Mods => self.mods_screen = None,
            // Browse mods may have installed some: the list is made again.
            Page::ModBrowser => self.mods_screen = None,
            Page::Packs => {
                // PackSelectionScreen.onClose: PackSelectionModel.commit.
                let data = self.data_pack_dir.take();
                if let Some(p) = self.pack_screen.take()
                    && p.changed
                {
                    let ids = p.commit();
                    if data.is_some() {
                        events.push(Event::DataPacks(ids));
                    } else {
                        // `PackSelectionModel.commit` already drops `server/…`
                        // ids; keep the same filter if the screen is rebuilt.
                        let ids = crate::packs::player_pack_ids(ids);
                        // The High Contrast option follows this list: a pack
                        // removed here must not leave the option reading on.
                        s.set_resource_packs(ids.clone());
                        // `Options.updateResourcePacks`' second list, so vanilla
                        // keeps a confirmed incompatible pack on the next launch
                        // instead of stripping it from `resourcePacks`.
                        s.file.set(
                            "incompatibleResourcePacks",
                            crate::options_file::V::List(p.model.incompatible_committed()),
                        );
                        self.pack_selection = ids.clone();
                        events.push(Event::Packs(ids));
                    }
                }
            }
            _ => {}
        }
        events.push(Event::Changed);
        if self.stack.is_empty() {
            events.push(Event::Close);
        }
        events
    }
    /// Typed text (the language search box).
    pub fn type_text(&mut self, atlas: &HudAtlas, text: &str) {
        if self.resource_error.is_some() {
            return;
        }
        if self.page() == Page::Packs
            && let Some(p) = &mut self.pack_screen
        {
            p.type_text(&crate::screen_draw::Measure(&atlas.font), text);
            return;
        }
        if self.page() == Page::Mods
            && let Some(p) = &mut self.mods_screen
        {
            p.type_text(&crate::screen_draw::Measure(&atlas.font), text);
            return;
        }
        if let Some(edit) = self.focused_box() {
            edit.insert_text(text);
            self.native_typed = true;
        } else if self.page() == Page::Language {
            self.language_search.insert_text(text);
            self.scroll = 0.0;
            self.relayout();
        } else if self.page() == Page::SplitProfiles {
            self.split_profiles.type_text(text);
        } else if self.page() == Page::ControllerRadialName {
            self.type_radial_name(text);
        } else if let Some(shell) = self.shell_mut() {
            if shell.typing() {
                shell.type_text(text);
            }
        } else if self.settings_search_active() {
            self.settings_search.insert_text(text);
            self.scroll = 0.0;
            self.relayout();
        }
    }
    /// Ctrl+A/C/V/X in the language or pack search box; false when neither
    /// is shown with the focus.
    pub fn shortcut(
        &mut self,
        atlas: &HudAtlas,
        shortcut: crate::clipboard::EditShortcut,
        clipboard: &mut dyn crate::clipboard::Clipboard,
    ) -> bool {
        if self.resource_error.is_some() || self.selected_key.is_some() {
            return false;
        }
        if self.page() == Page::Packs
            && let Some(p) = &mut self.pack_screen
        {
            let m = crate::screen_draw::Measure(&atlas.font);
            return p.shortcut(&m, shortcut, clipboard);
        }
        if self.page() == Page::Mods
            && let Some(p) = &mut self.mods_screen
        {
            let m = crate::screen_draw::Measure(&atlas.font);
            return p.shortcut(&m, shortcut, clipboard);
        }
        if let Some(edit) = self.focused_box() {
            edit.shortcut(shortcut, clipboard);
            self.native_typed = true;
            return true;
        }
        if self.page() == Page::Language {
            if self.language_search.shortcut(shortcut, clipboard) {
                self.scroll = 0.0;
            }
            // Select all, copy, paste and cut: the box's text is a layout input.
            self.relayout();
            return true;
        }
        if self.page() == Page::SplitProfiles {
            return self.split_profiles.shortcut(shortcut, clipboard);
        }
        if self.page() == Page::ControllerRadialName {
            return self.radial_name_shortcut(shortcut, clipboard);
        }
        if let Some(shell) = self.shell_mut() {
            return shell.shortcut(shortcut, clipboard);
        }
        if self.settings_search_active() {
            if self.settings_search.shortcut(shortcut, clipboard) {
                self.scroll = 0.0;
            }
            self.relayout();
            return true;
        }
        false
    }
    pub(super) fn bind_key(&mut self, s: &mut Settings, value: String) -> Vec<Event> {
        // The waiting marker and the binding are both layout inputs.
        self.relayout();
        self.pending_mod_key = None;
        let Some(name) = self.selected_key.take() else {
            return Vec::new();
        };
        if name == pages::PAGE_KEY {
            return self.bind_page_key(value);
        }
        if name == MOD_KEY {
            let (i, k) = self.selected_mod_key.take().unwrap_or_default();
            let Some((id, mapping)) = mod_mapping(s, i, k) else {
                return Vec::new();
            };
            // A modifier key bound on its own is the key, not a modifier held with itself.
            let own = match value.as_str() {
                "key.keyboard.left.shift" | "key.keyboard.right.shift" => crate::mod_list::SHIFT,
                "key.keyboard.left.control" | "key.keyboard.right.control" => {
                    crate::mod_list::CONTROL
                }
                "key.keyboard.left.alt" | "key.keyboard.right.alt" => crate::mod_list::ALT,
                _ => 0,
            };
            let modifiers = self.modifiers
                & (crate::mod_list::SHIFT | crate::mod_list::CONTROL | crate::mod_list::ALT)
                & !own;
            s.mods.set_binding(&id, &mapping, &value, modifiers);
            return vec![Event::Changed];
        }
        if !s.extras.set_key(name, value.clone()) {
            s.bind_key(name, &value);
        }
        vec![Event::Changed]
    }
    /// Mouse bindings use the same settings and persistence as keyboard bindings.
    pub fn bind_mouse(
        &mut self,
        s: &mut Settings,
        button: winit::event::MouseButton,
    ) -> Vec<Event> {
        self.bind_key(s, keybinds::mouse_name(button))
    }
    /// Completes a modifier-only mod binding when its key is released.
    pub fn key_released(&mut self, s: &mut Settings, key: winit::keyboard::KeyCode) -> Vec<Event> {
        if self.selected_key == Some(MOD_KEY) && self.pending_mod_key == Some(key) {
            return self.bind_key(
                s,
                keybinds::key_name(key)
                    .unwrap_or("key.keyboard.unknown")
                    .to_owned(),
            );
        }
        Vec::new()
    }
    /// Keys while the options are open. Returns events; `handled` false lets
    /// Escape fall through.
    pub fn key(
        &mut self,
        s: &mut Settings,
        atlas: &HudAtlas,
        key: winit::keyboard::KeyCode,
        text: Option<&str>,
    ) -> Vec<Event> {
        let shift = self.modifiers & crate::mod_list::SHIFT != 0;
        self.key_modifiers(s, atlas, key, text, shift)
    }

    /// Keys while the options are open, including Shift modifier state.
    pub fn key_modifiers(
        &mut self,
        s: &mut Settings,
        atlas: &HudAtlas,
        key: winit::keyboard::KeyCode,
        text: Option<&str>,
        shift: bool,
    ) -> Vec<Event> {
        let events = self.key_modifiers_unrevised(s, atlas, key, text, shift);
        if !events.is_empty() {
            self.relayout();
        }
        events
    }
    /// `key_modifiers` without the layout revision: search text and the keys
    /// that change a setting bump it themselves, and the events of the rest
    /// say whether the layout's inputs moved.
    pub(super) fn key_modifiers_unrevised(
        &mut self,
        s: &mut Settings,
        atlas: &HudAtlas,
        key: winit::keyboard::KeyCode,
        text: Option<&str>,
        shift: bool,
    ) -> Vec<Event> {
        use winit::keyboard::KeyCode as K;
        if self.page() == Page::HdrCalibration
            && let Some(c) = &mut self.calibration
        {
            let outcome = c.key(key);
            return self.calibration_outcome(s, outcome);
        }
        if self.resource_error.is_some() {
            if matches!(key, K::Escape | K::Enter | K::NumpadEnter) {
                self.resource_error = None;
                self.resource_error_title = None;
            }
            return Vec::new();
        }
        // `hasControlDownWithQuirk`: a word at a time in the pack and mod searches.
        let ctrl = self.modifiers & EDIT_MODIFIER != 0;
        // Ctrl+B types no b into a search, but AltGr's letters are text.
        let alt = self.modifiers & crate::mod_list::ALT != 0;
        let text = text.filter(|_| {
            crate::clipboard::types_text(ctrl, alt, crate::clipboard::ALTGR_IS_CTRL_ALT)
        });
        if self.page() == Page::Packs
            && let Some(p) = &mut self.pack_screen
        {
            let m = crate::screen_draw::Measure(&atlas.font);
            match key {
                // ConfirmScreen.keyPressed: Escape answers no.
                K::Escape if p.confirming() => {
                    p.cancel_confirm(&m);
                    return Vec::new();
                }
                _ if p.key(&m, key, text, shift, ctrl) => return Vec::new(),
                _ => {}
            }
        }
        if self.page() == Page::Mods
            && let Some(p) = &mut self.mods_screen
        {
            let m = crate::screen_draw::Measure(&atlas.font);
            match key {
                K::ArrowUp => {
                    p.step(-1);
                    return Vec::new();
                }
                K::ArrowDown => {
                    p.step(1);
                    return Vec::new();
                }
                _ if p.key(&m, key, text, shift, ctrl) => return Vec::new(),
                _ => {}
            }
        }
        if let Some(action) = self.selected_pad_action.take() {
            // As on Key Binds, Escape unbinds; other keys cancel.
            if key == K::Escape {
                s.controller.bind(action, None);
            }
            return vec![Event::Changed];
        }
        if self.selected_key.is_some() {
            // KeyBindsScreen.keyPressed: Escape unbinds.
            if self.selected_key == Some(MOD_KEY)
                && matches!(
                    key,
                    K::ShiftLeft
                        | K::ShiftRight
                        | K::ControlLeft
                        | K::ControlRight
                        | K::AltLeft
                        | K::AltRight
                )
            {
                self.pending_mod_key = Some(key);
                return Vec::new();
            }
            let value = if key == K::Escape {
                "key.keyboard.unknown".to_owned()
            } else {
                keybinds::key_name(key)
                    .unwrap_or("key.keyboard.unknown")
                    .to_owned()
            };
            return self.bind_key(s, value);
        }
        if self.page() == Page::SplitProfiles && self.split_profiles.key(key, text) {
            return Vec::new();
        }
        if self.page() == Page::ControllerRadialName {
            return self.radial_name_key(s, key, text);
        }

        // The size it was drawn at; before the first draw, one its keys can lay out at.
        let gui = if self.size.0 > 0.0 && self.size.1 > 0.0 {
            self.size
        } else {
            MIN_KEY_GUI
        };
        self.shell_framebuffers();
        if let Some(shell) = self.shell_mut() {
            let outputs = shell.key(s, key, text, shift, gui);
            return self.shell_events(s, outputs);
        }

        if key == K::Escape {
            // LanguageSelectScreen.onClose leaves the selection unconfirmed.
            if self.page() == Page::Language {
                self.language_choice = None;
            }
            return self.back(s);
        }

        // A focused mod text field takes every key but the ones that leave it.
        if self.focused_field().is_some() && !matches!(key, K::Tab | K::ArrowUp | K::ArrowDown) {
            if matches!(key, K::Enter | K::NumpadEnter) {
                self.focus = None;
                return Vec::new();
            }
            self.sync_field(s);
            if let Some(edit) = self.focused_box() {
                if !edit.key(key, false, shift)
                    && let Some(t) = text
                {
                    let typed: String = t.chars().filter(|c| !c.is_control()).collect();
                    if !typed.is_empty() {
                        edit.insert_text(&typed);
                    }
                }
                self.native_typed = true;
            }
            return self.take_typed(s);
        }

        // Search field text entry when search box is focused
        if self.focus == Some(FocusId::Search) {
            if key != K::Tab && key != K::ArrowDown {
                let search = if self.page() == Page::Language {
                    &mut self.language_search
                } else {
                    &mut self.settings_search
                };
                if !search.key(key, false, shift)
                    && let Some(t) = text
                {
                    let typed: String = t.chars().filter(|c| !c.is_control()).collect();
                    if !typed.is_empty() {
                        search.insert_text(&typed);
                    }
                }
                self.scroll = 0.0;
                self.relayout();
                return Vec::new();
            }
        } else if self.page() == Page::Language && self.focus.is_none() {
            if !self.language_search.key(key, false, shift)
                && let Some(t) = text
            {
                let typed: String = t.chars().filter(|c| !c.is_control()).collect();
                if !typed.is_empty() {
                    self.language_search.insert_text(&typed);
                }
            }
            self.scroll = 0.0;
            self.relayout();
        } else if self.settings_search_active() && self.focus.is_none() {
            if !self.settings_search.key(key, false, shift)
                && let Some(t) = text
            {
                let typed: String = t.chars().filter(|c| !c.is_control()).collect();
                if !typed.is_empty() {
                    self.settings_search.insert_text(&typed);
                }
            }
            self.scroll = 0.0;
            self.relayout();
        }

        // Gather focusables on the current page
        let layout = self.built_layout(s, self.size.0, self.size.1);
        let (widgets, top, bottom, content) = layout.parts();
        let has_search = (self.page() == Page::Language) || self.settings_search_active();
        let mut focusables: Vec<(FocusId, [f32; 4], bool)> = Vec::new();
        if has_search {
            let search = if self.page() == Page::Language {
                &self.language_search
            } else {
                &self.settings_search
            };
            focusables.push((
                FocusId::Search,
                [search.x, search.y, search.width, search.height],
                false,
            ));
        }
        for (i, wd) in widgets.iter().enumerate() {
            match &wd.kind {
                WKind::Button { active: true, .. }
                | WKind::Slider { .. }
                | WKind::Header { .. }
                | WKind::LanguageRow { .. }
                | WKind::Field { .. } => {
                    focusables.push((focus_id(i, wd), [wd.x, wd.y, wd.w, wd.h], wd.list));
                }
                _ => {}
            }
        }
        if focusables.is_empty() {
            return Vec::new();
        }

        // 1. Tab / Shift+Tab navigation
        if key == K::Tab {
            let at = self
                .focus
                .as_ref()
                .and_then(|fid| focusables.iter().position(|(id, ..)| id == fid));
            let next_idx = match at {
                None => {
                    if shift {
                        focusables.len() - 1
                    } else {
                        0
                    }
                }
                Some(p) => {
                    if shift {
                        (p + focusables.len() - 1) % focusables.len()
                    } else {
                        (p + 1) % focusables.len()
                    }
                }
            };
            let (next_id, rect, in_list) = &focusables[next_idx];
            self.focus = Some(next_id.clone());
            self.focus_from_keyboard = true;
            self.can_change_value = matches!(next_id, FocusId::Slider(_));
            self.sync_field(s);
            if *in_list {
                if rect[1] < top {
                    self.scroll -= (top - rect[1]) + 4.0;
                } else if rect[1] + rect[3] > bottom {
                    self.scroll += (rect[1] + rect[3] - bottom) + 4.0;
                }
                self.clamp_scroll(top, bottom, content);
            }
            return Vec::new();
        }

        // 2. Left / Right Arrow keys
        if matches!(key, K::ArrowLeft | K::ArrowRight) {
            let forward = key == K::ArrowRight;
            // If focused on a slider and in can_change_value mode: adjust the slider value!
            if let Some(FocusId::Slider(opt)) = self.focus
                && self.can_change_value
            {
                let width = widgets
                    .iter()
                    .find(|wd| matches!(wd.kind, WKind::Slider { opt: o, .. } if o == opt))
                    .map_or(150.0, |wd| wd.w);
                return self.step_slider_option(s, opt, forward, width);
            }
            // Otherwise, navigate horizontally using 2D focus stepping
            if let Some(fid) = &self.focus {
                if let Some(cur_pos) = focusables.iter().position(|(id, ..)| id == fid) {
                    let from = focusables[cur_pos].1;
                    let rects: Vec<[f32; 4]> = focusables.iter().map(|f| f.1).collect();
                    let dir = if forward {
                        gamepad::Button::DPadRight
                    } else {
                        gamepad::Button::DPadLeft
                    };
                    if let Some(next_idx) = gamepad::focus_step_rect(from, dir, &rects) {
                        let (next_id, rect, in_list) = &focusables[next_idx];
                        self.focus = Some(next_id.clone());
                        self.focus_from_keyboard = true;
                        self.can_change_value = false;
                        if *in_list {
                            if rect[1] < top {
                                self.scroll -= (top - rect[1]) + 4.0;
                            } else if rect[1] + rect[3] > bottom {
                                self.scroll += (rect[1] + rect[3] - bottom) + 4.0;
                            }
                            self.clamp_scroll(top, bottom, content);
                        }
                    }
                }
            } else {
                self.focus = Some(focusables[0].0.clone());
                self.focus_from_keyboard = true;
                self.can_change_value = false;
            }
            self.sync_field(s);
            return Vec::new();
        }

        // 3. Up / Down Arrow keys
        if matches!(key, K::ArrowUp | K::ArrowDown) {
            let down = key == K::ArrowDown;
            if let Some(fid) = &self.focus {
                if let Some(cur_pos) = focusables.iter().position(|(id, ..)| id == fid) {
                    let from = focusables[cur_pos].1;
                    let rects: Vec<[f32; 4]> = focusables.iter().map(|f| f.1).collect();
                    let dir = if down {
                        gamepad::Button::DPadDown
                    } else {
                        gamepad::Button::DPadUp
                    };
                    let step = gamepad::focus_step_strict(from, dir, &rects)
                        .or_else(|| gamepad::focus_step_vague(from, dir, &rects));
                    if let Some(next_idx) = step {
                        let (next_id, rect, in_list) = &focusables[next_idx];
                        self.focus = Some(next_id.clone());
                        self.focus_from_keyboard = true;
                        self.can_change_value = false;
                        if *in_list {
                            if rect[1] < top {
                                self.scroll -= (top - rect[1]) + 4.0;
                            } else if rect[1] + rect[3] > bottom {
                                self.scroll += (rect[1] + rect[3] - bottom) + 4.0;
                            }
                            self.clamp_scroll(top, bottom, content);
                        }
                    } else {
                        // Off the edge of visible rows: scroll the list
                        self.scroll += if down { 18.0 } else { -18.0 };
                        self.clamp_scroll(top, bottom, content);
                    }
                }
            } else {
                self.focus = Some(focusables[0].0.clone());
                self.focus_from_keyboard = true;
                self.can_change_value = false;
            }
            self.sync_field(s);
            return Vec::new();
        }

        // 4. Enter / Space selection keys
        if matches!(key, K::Enter | K::NumpadEnter | K::Space) {
            match &self.focus {
                Some(FocusId::Slider(_)) => {
                    self.can_change_value = !self.can_change_value;
                    return Vec::new();
                }
                Some(FocusId::Cycle(opt)) => {
                    let mut events = vec![Event::ButtonClick];
                    events.extend(self.cycle_option(s, *opt, shift, self.framebuffer));
                    return events;
                }
                Some(FocusId::Act(act)) => {
                    // A retained focus can name a button Reset All (or a
                    // per-row Reset) made inactive since: it is no longer
                    // among the focusable (active) widgets, so Enter must
                    // not dispatch it, as the mouse path already refuses
                    // inactive buttons.
                    let Some(button) = focusables.iter().find_map(|(id, ..)| match id {
                        FocusId::Act(button) if button == act => Some(button),
                        _ => None,
                    }) else {
                        return Vec::new();
                    };
                    let mut events = vec![Event::ButtonClick];
                    // Done can leave a shader subpage before back clears focus.
                    if matches!(button, Act::Done) {
                        self.clear_widget_focus();
                    }
                    self.activate_button(s, button, shift, self.framebuffer, &mut events);
                    if matches!(button, Act::NativeAdd(..) | Act::NativeRemove(..)) {
                        self.relayout();
                    }
                    return events;
                }
                Some(FocusId::Lang(code)) => {
                    // `LanguageSelectionList.Entry.keyPressed`: the selection
                    // key (`isSelection`: Enter, Space, keypad Enter) selects
                    // the row and finishes the screen at once (`onDone`), so
                    // the language applies on that one press.
                    let mut events = vec![Event::ButtonClick];
                    self.language_choice = Some(code.clone());
                    events.extend(self.back(s));
                    return events;
                }
                _ => {}
            }
        }
        Vec::new()
    }
}
