use super::*;
use crate::a11y::A11yName;

/// The save folder distinguishes worlds with the same in-game name.
pub(super) fn world_picker_folder(path: &Path) -> String {
    let folder = path
        .file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy();
    trf("Folder: {folder}", &[("folder", &folder)])
}

pub(super) fn world_picker_text(name: &str, folder: &str, t: &Theme) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .child(
            text(theme::LABEL)
                .text_color(t.ink)
                .truncate()
                .child(name.to_owned()),
        )
        .child(
            text(theme::CAPTION)
                .text_color(t.muted)
                .truncate()
                .child(folder.to_owned()),
        )
}

impl Launcher {
    pub(crate) fn mods_field(&mut self, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = self.theme;
        let m = &self.mods;
        let focused = m.focused;
        let placeholder = if t.glass {
            self.mods_placeholder()
        } else {
            tr("Search, then Enter").into()
        };
        let field = div()
            .id("mods-search")
            .track_focus(&m.focus)
            .child(crate::pad_nav::field(&m.focus))
            .flex()
            .items_center()
            .gap(px(10.))
            .when(!t.glass, |d| d.w(px(320.)))
            .h(px(theme::FIELD + 4.))
            .px(px(12.))
            .cut_straight()
            .bg(if focused {
                t.accent.opacity(0.12)
            } else {
                t.well
            })
            .text_size(px(theme::UI.px))
            .cursor_text()
            .child(if t.glass {
                crate::glass_ui::icon("search-01", 17., crate::glass_ui::white(0.55))
                    .into_any_element()
            } else {
                blocks::icon("search", 18., t.muted).into_any_element()
            })
            .child(line_edit::content_with(
                &m.text,
                &t,
                focused,
                false,
                false,
                placeholder,
            ))
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                window.focus(&this.mods.focus, cx);
                cx.notify();
            }))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                let had_text = !this.mods.text.text().trim().is_empty();
                match line_edit::handle(&mut this.mods.text, ev, cx) {
                    Key::Enter => this.mods_search(0),
                    _ if had_text
                        && this.mods.text.text().trim().is_empty()
                        && this.mods.source() == SourceId::Modrinth =>
                    {
                        this.mods_search(0)
                    }
                    Key::Escape => window.blur(cx),
                    Key::Pass => return,
                    _ => {}
                }
                cx.stop_propagation();
                cx.notify();
            }));
        // The glass look's: `rounded-[12px] h-11 bg-white/[0.07] px-3.5`, a 17 px search icon.
        let field = if t.glass {
            use horizon_theme::glass::{fill, radius};
            field
                .h(px(44.))
                .px(px(14.))
                .rounded(px(radius::ROW))
                .bg(crate::glass_ui::white(if focused {
                    fill::FIELD_FOCUS
                } else {
                    fill::FIELD
                }))
                .font_family(horizon_theme::glass::FONT)
                .text_size(px(14.))
        } else {
            field
        };
        line_edit::mouse(field, cx, |this| &mut this.mods.text)
    }

    /// The source control is shared by the Glass and Blocks layouts.
    pub(crate) fn mods_source_switch(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        switches(self.mods.kind, self.mods.java.is_some()).then(|| {
            let this = cx.entity().downgrade();
            segments(
                "mods-sources",
                &SOURCES,
                self.mods.source(),
                &self.theme,
                move |source, _, cx| {
                    let _ = this.update(cx, |this, cx| {
                        if this.mods.source != source {
                            this.mods.source = source;
                            this.mods.reset_browse_context();
                            this.mods_search(0);
                            cx.notify();
                        }
                    });
                },
            )
        })
    }

    pub(super) fn mods_compatibility_toggle(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = self.theme;
        let build = self.mods.can_filter_build();
        let (active, caption) = if build {
            (self.mods.browse.filters.works_on, tr("Works with my build"))
        } else {
            (self.mods.everything, tr("Show everything"))
        };
        let label = if t.glass {
            crate::glass_ui::text(13., FontWeight::NORMAL, 0.7)
        } else {
            text(theme::LABEL).text_color(t.ink_soft)
        };
        keyboard(div().id("mods-everything"), &t)
            .flex()
            .items_center()
            .gap(px(if t.glass { 10. } else { 8. }))
            .cursor_pointer()
            .child(widgets::switch_face("mods-everything-switch", active, &t))
            .child(label.child(caption))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if build {
                    let filters = &mut this.mods.browse.filters;
                    filters.works_on = !filters.works_on;
                    this.mods.shown = None;
                } else {
                    this.mods.toggle_everything();
                }
                this.mods_search(0);
                cx.notify();
            }))
    }

    pub(crate) fn mods_page(&mut self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        self.mods_load();
        if !self.mods.asked {
            self.mods_search(0);
        }
        if t.glass {
            return self.glass_mods_page(cx);
        }
        let header = page_header(
            "Mods",
            tr("Browse the Horizon Registry and find resource, shader and data packs on Modrinth."),
            &t,
        );
        let this = cx.entity().downgrade();
        let open = self.mods.kind;
        let kinds = blocks::tabs("mods-kind", &KINDS, open, &t, {
            let this = this.clone();
            move |kind, _, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.mods_set_kind(kind);
                    cx.notify();
                });
            }
        });
        // The registry lists only what was made for Horizon: no "everything", and of the filters
        // only its categories.
        let registry = self.mods.source() == SourceId::Horizon;
        let filters = self.mods_filters(cx);
        // The registry's sort sits below the GitHub row, above the list it orders.
        let registry_sort = registry.then(|| self.mods_sort_bar(cx));
        let controls = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(12.))
                    .child(self.mods_field(cx))
                    .when(
                        self.mods.can_show_everything() || self.mods.can_filter_build(),
                        |d| d.child(self.mods_compatibility_toggle(cx)),
                    ),
            )
            .children(
                self.mods_source_switch(cx)
                    .map(|switch| div().flex().child(switch)),
            )
            .child(filters)
            .children(self.mods_target_line(cx));
        // The kinds are inventory tabs on the panel that holds the open one.
        let body = blocks::panel(&t).flex().flex_col().gap(px(24.)).p(px(20.));
        let page = |body: Div| {
            div()
                .flex()
                .flex_col()
                .gap(px(32.))
                .child(header)
                .child(div().flex().flex_col().child(kinds).child(body))
        };
        if let Some(project) = self.mods_project_page(cx) {
            return page(body.children(self.mods_busy_plate()).child(project));
        }
        let mut body = body.children(self.mods_busy_plate());
        if self.mods.kind == PackKind::Modpack {
            body = body
                .child(self.imported_packs(cx))
                .child(div().h(px(2.)).bg(t.rule))
                .child(section_title("Browse modpacks", "search", &t));
        }
        body = body.child(controls);
        // Native mods from a GitHub link: Horizon instances, on the Mods tab.
        if self.mods.kind == PackKind::Mod && self.mods.java.is_none() {
            body = body.child(self.github_panel(cx));
        }
        body = body.children(registry_sort);
        if let Some(list) = self.mods_installed_list(cx) {
            body = body.child(list);
        }
        page(body.child(self.mods_results(cx)))
    }

    /// Which instance installs go into, even when it is the only one: native mods build into it.
    /// A modpack becomes an instance of its own.
    pub(super) fn mods_target_line(&self, cx: &mut Context<Self>) -> Option<Div> {
        let instance = self.selected_instance()?;
        if self.mods.kind == PackKind::DataPack {
            return Some(self.mods_world_picker(&instance.name, cx));
        }
        // The glass page's heading already says where installs go.
        if self.mods.kind == PackKind::Modpack || self.theme.glass {
            return None;
        }
        let name = [("instance", instance.name.as_str())];
        Some(text(theme::CAPTION).text_color(self.theme.muted).child(
            if self.instances.list.len() < 2 {
                trf("Installs into {instance}.", &name)
            } else {
                trf(
                    "Installs into {instance}: pick another instance on the left.",
                    &name,
                )
            },
        ))
    }

    /// The world data packs go into: one of the instance's, picked here.
    pub(super) fn mods_world_picker(&self, instance: &str, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let caption = |s: String| text(theme::CAPTION).text_color(t.muted).child(s);
        let Some((path, name)) = self.mods.selected_world() else {
            return div().child(caption(trf(
                "A data pack goes into a world, and {instance} has none yet: create one in the game, then come back.",
                &[("instance", instance)],
            )));
        };
        let open = self.mods.world_picker_open;
        let folder = world_picker_folder(path);
        let rounding = if t.glass {
            horizon_theme::glass::radius::ROW
        } else {
            theme::RADIUS
        };
        let trigger = keyboard(div().id("mods-world-picker"), &t)
            .flex()
            .items_center()
            .gap(px(12.))
            .h(px(48.))
            .px(px(12.))
            .rounded(px(rounding))
            .bg(t.plate_soft)
            .hover(move |s| s.bg(t.plate))
            .cursor_pointer()
            .child(world_picker_text(name, &folder, &t))
            .tooltip(crate::glass_ui::tip(folder))
            .child(
                blocks::icon("chevron-down", 16., t.muted).with_transformation(
                    gpui::Transformation::rotate(gpui::radians(if open {
                        std::f32::consts::PI
                    } else {
                        0.
                    })),
                ),
            )
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.mods.world_picker_open = !this.mods.world_picker_open;
                cx.notify();
            }));
        let trigger =
            crate::a11y::disclosure("mods-world-picker", trigger, open).a11y_name(tr("World"));
        let mut picker = div()
            .id("mods-world-picker-wrap")
            .flex()
            .flex_col()
            .gap(px(6.))
            .w_full()
            .max_w(px(360.))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" && this.mods.world_picker_open {
                    this.mods.world_picker_open = false;
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(caption(tr("Install data packs into this world").into()))
            .child(trigger);
        if open {
            let mut choices = div()
                .id("mods-world-choices")
                .flex()
                .flex_col()
                .max_h(px(242.))
                .overflow_y_scroll()
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .p(px(4.))
                .rounded(px(rounding))
                .bg(t.plate_soft);
            for (i, (path, name)) in self.mods.worlds.iter().enumerate() {
                let selected = self.mods.world.as_ref() == Some(path);
                let folder = world_picker_folder(path);
                let row = keyboard(div().id(("mods-world", i)), &t)
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(12.))
                    .h(px(46.))
                    .px(px(8.))
                    .rounded(px(rounding))
                    .cursor_pointer()
                    .when(selected, |d| d.bg(t.plate))
                    .hover(move |s| s.bg(t.plate))
                    .child(world_picker_text(name, &folder, &t))
                    .tooltip(crate::glass_ui::tip(folder))
                    .when(selected, |d| d.child(blocks::icon("check", 16., t.accent)));
                let path = path.clone();
                choices = choices.child(row.on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        this.mods.world = Some(path.clone());
                        this.mods.world_picker_open = false;
                        cx.notify();
                    },
                )));
            }
            picker = picker.child(crate::pad_nav::viewport_scope(choices));
        }
        div().child(picker)
    }

    /// The install under way and the last install's answer.
    /// The one-time notice before the first native mod is installed: native mods aren't
    /// sandboxed, and what the build takes. Its button installs the mod.
    pub(crate) fn mods_busy_plate(&self) -> Vec<Div> {
        let t = self.theme;
        let mut out = Vec::new();
        if let Some((what, line, f)) = &self.mods.busy {
            let caption = if what == "all" {
                tr("Updating")
            } else {
                tr("Installing")
            };
            out.push(
                plate(&t)
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .p(px(16.))
                    .child(caps(caption).text_color(t.accent))
                    .child(
                        text(theme::CAPTION)
                            .font_family(theme::MONO)
                            .text_color(t.ink_soft)
                            .truncate()
                            .child(format!("{line}  {:.0}%", f * 100.)),
                    ),
            );
        }
        // A short done line is said as a toast ([`Self::mods_message_tick`]), over the page: it
        // moves nothing here. A report, a long result and a failure stay on the page until
        // something replaces them.
        match &self.mods.message {
            Some(Ok(done)) => out.push(
                plate(&t)
                    .p(px(16.))
                    .text_size(px(theme::UI.px))
                    .text_color(t.ink)
                    .child(done.clone()),
            ),
            Some(Err(e)) => out.push(notice(e.clone(), &t)),
            None => {}
        }
        out
    }

    pub(super) fn mods_installed_list(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        let t = self.theme;
        let kind = self.mods.kind;
        // Each project's own icon (Modrinth's, asked for once), at the row's size.
        let ids = self
            .mods
            .installed
            .iter()
            .filter(|e| e.kind == kind && e.source == SourceId::Modrinth)
            .map(|e| e.project.clone())
            .collect();
        self.ask_project_icons(ids, cx);
        let icon_urls: Vec<Option<String>> = self
            .mods
            .installed
            .iter()
            .filter(|e| e.kind == kind)
            .map(|e| {
                (e.source == SourceId::Modrinth)
                    .then(|| self.project_icons.url(&e.project).map(str::to_owned))
                    .flatten()
            })
            .collect();
        let icons: Vec<Option<PathBuf>> = icon_urls
            .into_iter()
            .map(|url| url.and_then(|url| self.mods_image(&url, browser::images::ROW)))
            .collect();
        let all_dep_statuses = self.mods.dep_statuses();
        let entries_with_deps: Vec<(&installed::Entry, installed::DependencyStatus)> = self
            .mods
            .installed
            .iter()
            .zip(all_dep_statuses)
            .filter(|(e, _)| e.kind == kind)
            .collect();
        let entries: Vec<&installed::Entry> = entries_with_deps.iter().map(|(e, _)| *e).collect();
        let dep_statuses: Vec<installed::DependencyStatus> =
            entries_with_deps.into_iter().map(|(_, s)| s).collect();
        let native_entries = if kind == PackKind::Mod && self.mods.java.is_none() {
            self.native_files()
        } else {
            Vec::new()
        };
        if entries.is_empty() && native_entries.is_empty() {
            return None;
        }
        let mods_list = (kind == PackKind::Mod && self.mods.java.is_none())
            .then(|| java::mods_list(&self.mods.home()));
        let busy = self.mods.busy.is_some();
        let native = native_status::asks_for_build(&native_entries)
            || self.mods.java.is_none() && self.tracked_asks_for_build(&entries);
        let left_out = if native {
            self.native_left_out()
        } else {
            Vec::new()
        };
        let instance = self.selected_instance().map(|i| i.name.clone());
        let row = |i: usize| {
            if i >= entries.len() {
                return self.native_mod_row(
                    &native_entries[i - entries.len()],
                    mods_list.as_deref(),
                    busy,
                    cx,
                );
            }
            let e = entries[i];
            let dep_status = &dep_statuses[i];
            let key = (e.source, e.project.clone());
            let is_native = self.mods.java.is_none() && native_status::is_native_file(&e.file);
            // Many buttons take a second line rather than the mod's name.
            let mut right = div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_end()
                .gap(px(8.))
                .max_w(gpui::relative(0.6));
            if let Some(offer) = self.mods.update_offer(&key) {
                let mut update = button(
                    SharedString::from(format!("mods-update-{}", e.project)),
                    offer.label(),
                    Kind::Secondary,
                    &t,
                );
                if busy {
                    update = disabled(update);
                } else {
                    let (source, id) = key.clone();
                    update = update.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.mods_install(InstallRequest::Installed(source, id.clone()));
                        cx.notify();
                    }));
                }
                right = right.child(update);
            }
            if let Some(kept) = self
                .mods
                .chosen
                .get(&e.project)
                .filter(|_| e.source == SourceId::Horizon)
            {
                let mut recommended = button(
                    SharedString::from(format!("mods-recommended-{}", e.project)),
                    trf("Use recommended (kept at {version})", &[("version", kept)]),
                    Kind::Ghost,
                    &t,
                );
                if busy {
                    recommended = disabled(recommended);
                } else {
                    let id = e.project.clone();
                    recommended =
                        recommended.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.mods_install(InstallRequest::Installed(
                                SourceId::Horizon,
                                id.clone(),
                            ));
                            cx.notify();
                        }));
                }
                right = right.child(recommended);
            }
            let confirming = self.mods.confirm_remove.as_deref() == Some(e.project.as_str());
            let id = e.project.clone();
            let remove = button(
                SharedString::from(format!("mods-remove-{}", e.project)),
                if confirming {
                    "Remove for good"
                } else {
                    "Remove"
                },
                if confirming {
                    Kind::Secondary
                } else {
                    Kind::Ghost
                },
                &t,
            )
            .when(confirming, |b| b.text_color(t.danger))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.mods_remove_click(id.clone());
                cx.notify();
            }));
            let on = match &self.mods.java {
                _ if e.kind != PackKind::Mod => None,
                Some(_) => Some(java_instance::is_on(&self.mods.home(), e)),
                None if e.source == SourceId::Horizon => Some(horizon::mod_id(e).is_some_and(
                    |id| match mods_list.as_deref() {
                        Some(list) => java::is_enabled_in(list, id),
                        None => java::is_enabled(&self.mods.home(), id),
                    },
                )),
                None => None,
            };
            if let Some(on) = on {
                let entry = e.clone();
                right = right.child(
                    div()
                        .id(SharedString::from(format!("mods-switch-{}", e.project)))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .cursor_pointer()
                        // Each row's switch needs its own id: a knob's slide is tracked by id
                        // alone, so one shared name would slide every row's knob for another
                        // row's change, leaving on knobs on the left and the off knob on the
                        // right (#21308).
                        .child(switch(format!("mods-switch-knob-{}", e.project), on, &t))
                        .child(text(theme::LABEL).text_color(t.ink_soft).child(if on {
                            tr("On")
                        } else {
                            tr("Off")
                        }))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.mods_switch(&entry);
                            cx.notify();
                        })),
                );
            }
            if is_native {
                right = right.child(blocks::badge(tr("NATIVE"), t.muted, &t));
            }
            if is_native && self.settings.native_mods_allowed_at.is_none() {
                let entry = e.clone();
                right = right
                    .child(blocks::badge(tr("Needs permission"), t.muted, &t))
                    .child(
                        button(
                            SharedString::from(format!("native-permission-{}", e.project)),
                            "Allow native mods",
                            Kind::Secondary,
                            &t,
                        )
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                this.pending_consent = Some(PendingConsent::Toggle(entry.clone()));
                                cx.notify();
                            },
                        )),
                    );
            }
            if is_native {
                let folder = self.mods.home().join(native_mods::INSTALLED);
                right = right.child(
                    button(
                        SharedString::from(format!("mods-folder-{}", e.project)),
                        "Open folder",
                        Kind::Ghost,
                        &t,
                    )
                    .on_click(move |_, _, cx| {
                        let _ = std::fs::create_dir_all(&folder);
                        crate::glass_toast::open(cx, &folder);
                    }),
                );
            }
            if !dep_status.missing_deps.is_empty() {
                right = right.child(blocks::badge(tr("Missing dependency"), t.warn, &t));
            }
            right = right.child(remove);
            let detail = div()
                .flex()
                .flex_col()
                .child({
                    let from = e
                        .source
                        .shown_for(&e.project)
                        .map(|s| trf("from {source}", &[("source", s)]));
                    let needed = if !dep_status.required_by.is_empty() {
                        Some(trf(
                            "Needed by {mods}",
                            &[("mods", &dep_status.required_by.join(", "))],
                        ))
                    } else {
                        e.dependency
                            .then(|| tr("needed by another pack").to_string())
                    };
                    let part = (e.source == SourceId::Horizon)
                        .then(|| horizon::primary_title(&e.project))
                        .flatten()
                        .map(|title| trf("part of {title}", &[("title", &title)]));
                    let with = (e.source == SourceId::Horizon)
                        .then(|| {
                            let n = horizon::installed_companion_count(
                                &e.project,
                                &self.mods.installed,
                            );
                            (n > 0).then(|| {
                                trf(
                                    "with {count} companion packages installed",
                                    &[("count", &n.to_string())],
                                )
                            })
                        })
                        .flatten();
                    let origin: Vec<String> = from
                        .into_iter()
                        .chain(needed)
                        .chain(part)
                        .chain(with)
                        .collect();
                    e.verdict
                        .iter()
                        .map(|v| tr(v).to_string())
                        .chain([self.mods.held_label(e).unwrap_or_else(|| e.number.clone())])
                        .chain((!origin.is_empty()).then(|| origin.join(", ")))
                        .chain([e.file.clone()])
                        .collect::<Vec<_>>()
                        .join(" · ")
                })
                .children((!dep_status.missing_deps.is_empty()).then(|| {
                    div().text_color(t.warn).child(trf(
                        "Missing required dependencies: {deps}",
                        &[("deps", &dep_status.missing_deps.join(", "))],
                    ))
                }))
                .children((confirming && !dep_status.required_by.is_empty()).then(|| {
                    div().text_color(t.danger).child(trf(
                        "Required by {mods}. Click Remove for good to remove anyway.",
                        &[("mods", &dep_status.required_by.join(", "))],
                    ))
                }))
                .children(instance.as_ref().filter(|_| is_native).map(|name| {
                    div()
                        .text_color(t.ink)
                        .child(trf("Installed in {instance}", &[("instance", name)]))
                }))
                .children(e.skipped.iter().map(|s| {
                    div()
                        .text_color(t.ink_soft)
                        .child(trf("Not ported: {item}", &[("item", s)]))
                }))
                .child(div().font_family(theme::MONO).child(trf(
                    "checked: {checksum}",
                    &[("checksum", &short_sum(&e.checksum))],
                )));
            slot_row(
                Some(blocks::slot(
                    icons[i].clone().map(gpui::ImageSource::from),
                    &e.title,
                    40.,
                    slot_radius(),
                    &t,
                )),
                e.title.clone(),
                Some(detail.into_any_element()),
                Some(right.into_any_element()),
                &t,
            )
        };
        // Every kind's updates at once, whichever tab is open.
        let updatable = self.mods_updatable().len();
        let update_all = (updatable > 0).then(|| {
            let b = button(
                "mods-update-all",
                trf("Update all ({count})", &[("count", &updatable.to_string())]),
                Kind::Secondary,
                &t,
            );
            if busy {
                disabled(b)
            } else {
                b.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.mods_update_all();
                    cx.notify();
                }))
            }
        });
        let list = installed_cull::column(
            &self.mods.installed_list,
            &self.content_scroll.handle,
            &entries,
            &native_entries,
            self.mods.confirm_remove.as_deref(),
            self.github.confirm_remove.as_deref(),
            row,
        );
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(caps(tr("Installed")).text_color(t.muted))
                        .children(update_all),
                )
                .children(native.then(|| self.native_build(cx)).flatten())
                .children(
                    left_out
                        .iter()
                        .map(|left| div().text_color(t.warn).child(left.label())),
                )
                .child(list),
        )
    }

    pub(super) fn mods_retry_button(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        button("mods-retry", "Try again", Kind::Secondary, &self.theme).on_click(cx.listener(
            |this, _: &ClickEvent, _, cx| {
                this.retry_mods_page();
                cx.notify();
            },
        ))
    }

    pub(super) fn mods_results(&mut self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let m = &self.mods;
        if let Some(e) = &m.error {
            return div()
                .child(notice(e.clone(), &t))
                .child(self.mods_retry_button(cx));
        }
        let shown = m.shown();
        if shown.is_empty() {
            let line: std::borrow::Cow<'_, str> = if m.kind == PackKind::Shader && m.java.is_some()
            {
                tr("Shader packs for Java instances aren't supported yet.").into()
            } else if m.searching || !m.searched {
                tr("Searching…").into()
            } else if !m.results.is_empty() {
                tr("Nothing found that runs in Horizon. Show everything lists the rest.").into()
            } else if m.named() {
                tr("Nothing found.").into()
            } else if let Some(target) = m.java_for(m.kind) {
                trf(
                    "Nothing found for {target}.",
                    &[("target", &target.describe(m.kind))],
                )
                .into()
            } else if m.source() == SourceId::Horizon {
                tr("Nothing in Horizon's registry matches yet.").into()
            } else if m.everything || !m.can_show_everything() {
                tr("Nothing found.").into()
            } else {
                tr("Nothing found that runs in Horizon. Show everything lists the rest.").into()
            };
            let out = div().flex().flex_col().child(centered(&line, &t));
            return self.mods_pagination(out, cx);
        }
        let result_count = shown.len();
        let rows = m.results_list.clone();
        let scroll = self.content_scroll.handle.clone();
        let row = |i: usize| {
            let project = self.mods.results[shown[i]].clone();
            let icon = self.mods_icon(&project, 56., 0.);
            let p = &project;
            let m = &self.mods;
            let busy = m.busy.as_ref().map(|b| b.0.as_str());
            let support = m.support(p);
            let checking = m.checking(p);
            let color = match support {
                Support::Works => t.success,
                Support::Partial(_) => t.warn,
                Support::No(_) => t.muted,
            };
            let mut right = div().flex().items_center().gap(px(8.)).child(blocks::badge(
                m.fit_label(p).unwrap_or_else(|| support.label()),
                color,
                &t,
            ));
            let page_url = p.page.clone();
            if !page_url.is_empty() {
                right = right.child(
                    button(
                        SharedString::from(format!("mods-page-{}", p.id)),
                        "Page",
                        Kind::Ghost,
                        &t,
                    )
                    .on_click(move |_, _, cx| cx.open_url(&page_url)),
                );
            }
            if busy == Some(p.id.as_str()) {
                right = right.child(caps(tr("Installing")).text_color(t.accent));
            } else if m.entry(p).is_some() {
                right = right.child(caps(tr("Installed")).text_color(t.muted));
            } else if checking {
                right = right.child(caps(tr("Checking")).text_color(t.muted));
            } else if support.installable() {
                let label = if p.kind == PackKind::Modpack {
                    "Import"
                } else {
                    "Install"
                };
                let mut install = button(
                    SharedString::from(format!("mods-install-{}", p.id)),
                    label,
                    Kind::Secondary,
                    &t,
                );
                if busy.is_some() {
                    install = disabled(install);
                } else {
                    let p = p.clone();
                    install = install.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.mods_install(InstallRequest::Browse(Box::new(p.clone())));
                        cx.notify();
                    }));
                }
                right = right.child(install);
            }
            let mut by = Vec::new();
            by.extend(p.built_for());
            if !p.author.is_empty() {
                by.push(trf("by {author}", &[("author", &p.author)]));
            }
            by.push(trf("{count} downloads", &[("count", &count(p.downloads))]));
            if p.source == SourceId::Horizon {
                let n = horizon::companion_count(&p.id);
                if n > 0 {
                    by.push(trf(
                        "{count} companion packages",
                        &[("count", &n.to_string())],
                    ));
                }
            }
            if let Some(source) = p.source.shown_for(&p.id) {
                by.push(trf("from {source}", &[("source", source)]));
            }
            if !p.license.is_empty() {
                by.push(p.license.clone());
            }
            let detail = div()
                .flex()
                .flex_col()
                .child(div().truncate().child(p.summary.clone()))
                .child(by.join(" · "))
                .children(
                    (p.source == SourceId::Horizon)
                        .then(|| stars(&p.id, &t))
                        .flatten(),
                )
                .children(
                    support
                        .reason()
                        .map(|r| div().text_color(t.ink_soft).child(r.to_string())),
                )
                .children(
                    m.about(p)
                        .map(|about| div().text_color(t.ink_soft).child(about.lines.join(" · "))),
                );
            let open = p.clone();
            let name = div()
                .id(SharedString::from(format!("mods-open-{}", p.id)))
                .flex()
                .items_center()
                .gap(px(12.))
                .cursor_pointer()
                .child(icon)
                .child(div().hover(|s| s.underline()).child(p.title.clone()))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.mods_open(open.clone());
                    cx.notify();
                }));
            index_row(
                m.page * PAGE + i + 1,
                name,
                Some(detail.into_any_element()),
                Some(right.into_any_element()),
                &t,
            )
        };
        let list = rows.column(&scroll, result_count, 8., |_| false, row);
        self.mods_pagination(div().flex().flex_col().child(list), cx)
    }

    /// Pagination controls under `out` when results span multiple pages.
    pub(super) fn mods_pagination(&self, mut out: Div, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let Some(p) = self.mods.pagination() else {
            return out;
        };
        let searching = self.mods.searching;
        let current = p.page;

        let mut prev = button("mods-page-prev", tr("Previous"), Kind::Ghost, &t);
        if p.can_prev {
            prev = prev.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.mods_go_page(current.saturating_sub(1));
                cx.notify();
            }));
        } else {
            prev = disabled(prev);
        }

        let mut controls = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .child(prev);

        for item in p.items {
            match item {
                PageItem::Ellipsis => {
                    controls = controls
                        .child(text(theme::LABEL).text_color(t.muted).px(px(4.)).child("…"));
                }
                PageItem::Page(target) => {
                    let label = (target + 1).to_string();
                    let id = SharedString::from(format!("mods-page-{target}"));
                    if target == current {
                        controls =
                            controls.child(button(id, label, Kind::Secondary, &t).cursor_default());
                    } else {
                        let mut btn = button(id, label, Kind::Ghost, &t);
                        if searching {
                            btn = disabled(btn);
                        } else {
                            btn = btn.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.mods_go_page(target);
                                cx.notify();
                            }));
                        }
                        controls = controls.child(btn);
                    }
                }
            }
        }

        let mut next = button("mods-page-next", tr("Next"), Kind::Ghost, &t);
        if p.can_next {
            next = next.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.mods_go_page(current + 1);
                cx.notify();
            }));
        } else {
            next = disabled(next);
        }
        controls = controls.child(next);

        let indicator = text(theme::CAPTION)
            .font_family(theme::MONO)
            .text_color(t.muted)
            .child(p.indicator);

        out = out.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .pt(px(16.))
                .child(controls)
                .child(indicator),
        );
        out
    }
}
