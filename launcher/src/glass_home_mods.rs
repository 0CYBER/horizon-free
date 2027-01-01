//! Home's Mods tab in the glass look (the mockup's `InstanceMods`, `launcher-views.tsx`): "N mods
//! in {instance}" and + Find mods over one `ROW` per mod, its icon, name and "version · source".
//! The launcher's own controls fit in: the filter and Update all in the head, a mod's update
//! and its on/off `Toggle` at the row's end. Dark appearance only.
use super::*;
use crate::a11y::A11yName;
use crate::glass_ui::{self as ui, white};
use build_mode::ModKind;
use glass_home_lists::Listener;
use horizon_launcher::browser::{self, installed, Project};
use horizon_launcher::github_mods;
use horizon_theme::glass::{ink, radius};
use instance_mods::ModRow;
use servers_page::Field;

impl Launcher {
    /// Home's Mods tab, for the selected instance.
    pub(super) fn glass_instance_mods(&mut self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let busy = self.mods.busy.is_some();
        let updates = self.mods_updatable().len();
        let name = self
            .selected_instance()
            .map(|i| i.name.clone())
            .unwrap_or_default();
        let m = &self.instance_mods;
        let count = m.list.len();
        let mut body = div().flex().flex_col();
        body = body.children(self.mods_busy_plate());
        if !m.listed() {
            return body
                .child(ui::empty().child(tr("Reading the mods…")))
                .child(m.pending_list(&self.content_scroll.handle));
        }
        if count == 0 {
            return body.child(
                ui::empty()
                    .flex()
                    .gap(px(4.))
                    .child(trf("No mods in {name} yet.", &[("name", &name)]))
                    .child(
                        ui::link("instance-mods-find", tr("Find mods"), &t).on_click(find_mods(cx)),
                    ),
            );
        }
        let note = match count {
            1 => trf("1 mod in {name}", &[("name", &name)]),
            _ => trf(
                "{count} mods in {name}",
                &[("count", &count.to_string()), ("name", &name)],
            ),
        };
        let filter = self
            .servers
            .value(Field::InstanceModsFilter)
            .trim()
            .to_lowercase();
        let field = self.field(Field::InstanceModsFilter, tr("Filter installed"), 220., cx);
        let update_all = (updates > 0 && !busy).then(|| {
            ui::quiet(
                "instance-mods-update-all",
                trf("Update all ({count})", &[("count", &updates.to_string())]),
                36.,
                &t,
            )
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.mods_update_all();
                cx.notify();
            }))
        });
        let visible: Vec<ModRow> = self
            .instance_mods
            .list
            .iter()
            .filter(|r| filter.is_empty() || r.name.to_lowercase().contains(&filter))
            .cloned()
            .collect();
        let selected = self.instance_mods.selected.len();
        let all_visible_selected = !visible.is_empty()
            && visible
                .iter()
                .all(|r| self.instance_mods.selected.contains(&r.file));
        let select_all = (visible.len() > 1 && !busy).then(|| {
            ui::quiet(
                "instance-mods-select-all",
                if all_visible_selected {
                    tr("Select none")
                } else {
                    tr("Select all")
                },
                36.,
                &t,
            )
            .on_click(cx.listener({
                let visible = visible.clone();
                move |this, _: &ClickEvent, _, cx| {
                    this.instance_mods.select_visible(&visible);
                    cx.notify();
                }
            }))
        });
        let confirming = self.instance_mods.confirm_remove_selected;
        let remove_selected = (selected > 0 && !busy).then(|| {
            ui::tabular(
                ui::quiet(
                    "instance-mods-remove-selected",
                    if confirming {
                        trf(
                            "Remove {count} for good",
                            &[("count", &selected.to_string())],
                        )
                    } else {
                        trf(
                            "Remove selected ({count})",
                            &[("count", &selected.to_string())],
                        )
                    },
                    36.,
                    &t,
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if this.instance_mods.confirm_remove_selected {
                        this.remove_selected_mods();
                    } else {
                        this.instance_mods.confirm_remove_selected = true;
                    }
                    cx.notify();
                })),
            )
        });
        let missing = self.missing_mods();
        let remove_missing = (missing > 0 && !busy).then(|| {
            ui::quiet(
                "instance-mods-remove-missing",
                trf(
                    "Remove missing ({count})",
                    &[("count", &missing.to_string())],
                ),
                36.,
                &t,
            )
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.forget_missing_mods(None);
                cx.notify();
            }))
        });
        body = body.child(
            ui::list_head(note).child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(field)
                    .children(select_all)
                    .children(remove_selected)
                    .children(update_all)
                    .children(remove_missing)
                    .child(
                        ui::quiet_icon(
                            "instance-mods-add",
                            Some("plus-sign"),
                            tr("Find mods"),
                            36.,
                            &t,
                        )
                        .on_click(find_mods(cx)),
                    ),
            ),
        );
        let native = self.mods.java.is_none()
            && self.instance_mods.list.iter().any(|r| {
                r.native_id().is_some()
                    || r.entry
                        .as_ref()
                        .is_some_and(|e| native_status::is_native_file(&e.file))
            });
        body = body.children(native.then(|| self.native_build(cx)).flatten());
        // Mods the last build left out stay installed: the build says which, and why.
        let left_out = if native {
            self.native_left_out()
        } else {
            Vec::new()
        };
        // Each with Switch off, which stops the build trying it until its author updates it.
        let t = self.theme;
        let lines: Vec<Div> = left_out
            .iter()
            .map(|left| {
                let row = self
                    .instance_mods
                    .list
                    .iter()
                    .find(|r| r.on && r.has_switch() && r.native_id() == Some(left.id.as_str()))
                    .cloned();
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        ui::text(13., FontWeight::NORMAL, 1.)
                            .text_color(ui::warn())
                            .flex_1()
                            .min_w_0()
                            .child(left.label()),
                    )
                    .children(row.map(|row| {
                        ui::quiet(
                            SharedString::from(format!("left-off-{}", left.id)),
                            tr("Switch off"),
                            32.,
                            &t,
                        )
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                match &row.native {
                                    Some(native) => this.switch_native_mod(native, true),
                                    None => this.switch_mod(&row),
                                }
                                cx.notify();
                            },
                        ))
                    }))
            })
            .collect();
        body = body.children((!lines.is_empty()).then(|| self.panel().gap(px(8.)).children(lines)));
        let rows = visible;
        if rows.is_empty() {
            return body.child(ui::empty().child(tr("No mod matches.")));
        }
        // A modpack has hundreds: only the rows near the view are built.
        let shown = (rows.len(), filter);
        if self.instance_mods.shown != shown {
            self.instance_mods.shown = shown;
            self.instance_mods.cull.reset();
        }
        let (cull, scroll) = (
            self.instance_mods.cull.clone(),
            self.content_scroll.handle.clone(),
        );
        let native_snapshot = native.then(|| self.native_row_snapshot(cx));
        let list = cull.column(
            &scroll,
            rows.len(),
            0.,
            |_| false,
            |i| {
                self.glass_mod_row(
                    rows[i].clone(),
                    &left_out,
                    native_snapshot.as_ref(),
                    busy,
                    cx,
                )
                .into_any_element()
            },
        );
        body.child(crate::a11y::list(
            "mods-list",
            div().id("mods-list").flex().flex_col().w_full().child(list),
            tr("Installed mods"),
        ))
    }

    fn glass_mod_row(
        &mut self,
        row: ModRow,
        left_out: &[native_mods::LeftOut],
        native_snapshot: Option<&build_mode::NativeRowSnapshot>,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let key = SharedString::from(format!("mod-{}", row.file));
        let hovered = self.list_hover.as_ref() == Some(&key);
        let hover = self.list_hover_listener(key.clone(), cx);
        // `PixelIcon` at 36, round at `round(36 · 0.26)`; the lists' plain tile without one.
        let known = row.icon.is_some()
            || row
                .entry
                .as_ref()
                .is_some_and(|e| self.project_icon(e).is_some());
        let icon = if known {
            self.mod_icon(row.entry.as_ref(), row.icon.clone(), 36., 9.)
                .relative()
                .into_any_element()
        } else {
            glass_home_lists::picture(None, "puzzle")
        };
        let source = if row.missing {
            tr("File missing").to_string()
        } else if let Some(error) = &row.error {
            error.clone()
        } else {
            let base = if let Some(origin) = row.native.as_ref().and_then(|n| n.origin.as_ref()) {
                trf("from GitHub: {source}", &[("source", &origin.label())])
            } else {
                match &row.entry {
                    Some(e) => e.source.label().to_string(),
                    None => tr("Local file").to_string(),
                }
            };
            let mut parts = vec![base];
            if !row.required_by.is_empty() {
                parts.push(trf(
                    "Needed by {mods}",
                    &[("mods", &row.required_by.join(", "))],
                ));
            } else if row.entry.as_ref().is_some_and(|e| e.dependency) {
                parts.push(tr("needed by another mod").to_string());
            }
            if !row.missing_deps.is_empty() {
                parts.push(trf(
                    "Missing: {deps}",
                    &[("deps", &row.missing_deps.join(", "))],
                ));
            }
            parts.join(" · ")
        };
        let held = row.entry.as_ref().and_then(|e| self.mods.held_label(e));
        let version = held.as_deref().unwrap_or(&row.version);
        let note = match version.is_empty() {
            true => source,
            false => format!("{version} · {source}"),
        };
        let update = row.entry.as_ref().filter(|_| !row.missing).and_then(|e| {
            let key = (e.source, e.project.clone());
            let offer = self.mods.update_offer(&key)?;
            let (source, id) = key;
            let chip = ui::quiet(
                SharedString::from(format!("mod-update-{id}")),
                match offer.back {
                    true => offer.label(),
                    false => trf("Update {version}", &[("version", &offer.number)]),
                },
                32.,
                &t,
            );
            Some(match busy {
                true => chip.opacity(0.4).cursor_default(),
                false => chip.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.mods_install(crate::mods_page::InstallRequest::Installed(
                        source,
                        id.clone(),
                    ));
                    cx.notify();
                })),
            })
        });
        let status = self.mod_status(&row, left_out, native_snapshot, cx);
        // Switched off or on, the row eases between its looks with the switch: the status fades
        // in anew, and an off mod's icon and name dim. A missing file has no switch to follow.
        let switched = row.on || row.missing;
        let fresh = motion::became(&format!("mod-on-{}", row.file), switched, motion::POP);
        let lit = motion::settle(
            &format!("mod-lit-{}", row.file),
            switched,
            horizon_theme::MOVE,
        );
        let dim = 0.5 + 0.5 * lit.clamp(0., 1.);
        // A GitHub mod keeps its Update (or Check for updates) and Source on the row.
        let github = row
            .native
            .as_ref()
            .and_then(|n| n.origin.as_ref())
            .map(|origin| self.github_actions(origin, busy || self.github.busy(), cx));
        let destination = (row.entry.as_ref())
            .and_then(installed_destination)
            .or_else(|| {
                row.native
                    .as_ref()
                    .and_then(|n| n.origin.as_ref())
                    .map(|origin| ModDestination::External(origin.source_url()))
            });
        let menu = self.mod_menu(&row, busy, cx);
        let switch_row = row.clone();
        // A missing file has nothing to switch: its one action is Remove.
        let controls = if row.missing {
            let chip = ui::quiet(
                SharedString::from(format!("mod-remove-missing-{}", row.file)),
                tr("Remove"),
                32.,
                &t,
            )
            .a11y_name(trf("Remove {name}", &[("name", &row.name)]));
            div().child(match busy {
                true => chip.opacity(0.4).cursor_default(),
                false => chip.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.forget_missing_mods(Some(&switch_row.file));
                    cx.notify();
                })),
            })
        } else {
            div().children(row.has_switch().then(|| {
                ui::toggle(
                    SharedString::from(format!("mod-switch-{}", row.file)),
                    row.name.clone(),
                    row.on,
                    self.look.accent,
                    self.look.on_accent,
                    &t,
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    match &switch_row.native {
                        Some(native) => this.switch_native_mod(native, switch_row.on),
                        None => this.switch_mod(&switch_row),
                    }
                    cx.notify();
                }))
            }))
        };
        let ticked = self.instance_mods.selected.contains(&row.file);
        let select_file = row.file.clone();
        let select = div()
            .id(SharedString::from(format!("mod-select-{}", row.file)))
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(22.))
            .rounded(px(6.))
            .border_1()
            .border_color(white(if ticked { 0.45 } else { 0.22 }))
            .bg(white(if ticked { 0.14 } else { 0.03 }))
            .tooltip(ui::tip(if ticked {
                tr("Selected for removal")
            } else {
                tr("Select for removal")
            }))
            .children(ticked.then(|| ui::icon("tick-02", 14., white(0.95)).relative()));
        let select = match busy {
            true => select.opacity(0.4).cursor_default(),
            false => crate::keyboard(select.cursor_pointer(), &t).on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    this.instance_mods.toggle_select(&select_file);
                    cx.stop_propagation();
                    cx.notify();
                },
            )),
        };
        let title = if let Some(destination) = destination {
            let name = row.name.clone();
            let row_file = row.file.clone();
            crate::a11y::control(
                SharedString::from(format!("mod-open-{row_file}")),
                crate::keyboard(
                    div()
                        .id(SharedString::from(format!("mod-open-{row_file}")))
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .gap(px(8.))
                        .rounded(px(radius::SMALL))
                        .px(px(4.))
                        .py(px(2.))
                        .cursor_pointer()
                        .hover(|s| s.bg(white(0.06)))
                        .when_some(held, |el, text| el.tooltip(ui::tip(text)))
                        .child(div().flex_none().opacity(dim).child(icon))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .opacity(dim)
                                .child(ui::list_text(name, note)),
                        )
                        .child(ui::icon("arrow-right-01", 15., white(ink::QUIET)).relative())
                        .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                            if this.closed_by_this_press(event) {
                                return;
                            }
                            match &destination {
                                ModDestination::Project(project) => {
                                    this.mods_open_from_home(project.as_ref().clone());
                                }
                                ModDestination::External(url) => cx.open_url(url),
                            }
                            cx.stop_propagation();
                            cx.notify();
                        })),
                    &t,
                ),
                gpui::Role::Link,
                trf("Open {page}", &[("page", &row.name)]),
            )
            .into_any_element()
        } else {
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(px(8.))
                .child(div().flex_none().opacity(dim).child(icon))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .opacity(dim)
                        .child(ui::list_text(row.name.clone(), note)),
                )
                .into_any_element()
        };
        ui::list_row_static(key, hovered, hover, &t)
            .a11y_name(row.name.clone())
            .child(select)
            .child(title)
            .children(row.kind.as_ref().map(|(kind, _)| {
                self.with_reason(
                    kind_pill(*kind).id(SharedString::from(format!("kind-{}", row.file))),
                    kind.hint(),
                )
            }))
            .child(status.relative().opacity(fresh.clamp(0., 1.)))
            .children(update.map(|u| u.relative()))
            .children(github.map(|g| g.relative()))
            .child(
                controls
                    .relative()
                    .flex()
                    .items_center()
                    .rounded(px(radius::CONTROL)),
            )
            .child(menu)
            .text_color(white(1.))
    }

    /// The row's one status: a dot and a short word, in the colour of what it says. Each native
    /// mod has its own: only the mods that changed need a build, and a failed build marks only
    /// the mods that stopped it.
    fn mod_status(
        &self,
        row: &ModRow,
        left_out: &[native_mods::LeftOut],
        native_snapshot: Option<&build_mode::NativeRowSnapshot>,
        cx: &mut Context<Self>,
    ) -> Div {
        let id = row.native_id().map(str::to_owned);
        let mine = self
            .selected_instance()
            .is_some_and(|i| self.native_for.as_deref() == Some(i.id.as_str()));
        let unbuilt = id
            .as_deref()
            .and_then(|id| native_snapshot.and_then(|snap| snap.mod_unbuilt(id)));
        let left = id
            .as_deref()
            .and_then(|id| left_out.iter().find(|l| l.id == id));
        let refused = self.instance_mods.refused.get(&row.file);
        let (word, color) = match id.as_deref() {
            _ if row.missing => (tr("File missing"), ui::warn()),
            _ if !row.on => (tr("Off"), white(ink::QUIET)),
            _ if row.error.is_some() => (tr("Failed"), ui::danger()),
            _ if !row.missing_deps.is_empty() => (tr("Missing dependency"), ui::warn()),
            // The game refuses to load it.
            None if refused.is_some() => (tr("Does not fit"), ui::warn()),
            None if self.instance_mods.unchecked.contains(&row.file) => {
                (tr("Unchecked"), white(ink::QUIET))
            }
            None => (tr("Ready"), ui::live()),
            // The last build left it out: the card above says why, with Switch off.
            Some(_) if left.is_some() => (tr("Left out"), ui::warn()),
            Some(id) if mine && self.native_failed_mods.iter().any(|f| f == id) => {
                (tr("Failed"), ui::danger())
            }
            Some(_) if mine && unbuilt == Some(true) && self.native_step.is_some() => {
                (tr("Building"), ui::color(self.look.accent))
            }
            // Native mods run as real code: nothing builds until the player allows them.
            Some(_) if self.settings.native_mods_allowed_at.is_none() => {
                (tr("Needs permission"), ui::warn())
            }
            Some(id) if native_snapshot.is_some_and(|snap| snap.route_is_invalid(id)) => {
                (tr("Does not fit"), ui::warn())
            }
            Some(_) if unbuilt.is_none() => (tr("Reading the mods…"), white(ink::QUIET)),
            Some(_) if unbuilt == Some(true) => (tr("Needs build"), ui::warn()),
            Some(_) => (tr("Ready"), ui::live()),
        };
        let shown = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .child(div().size(px(6.)).rounded_full().bg(color))
            .child(
                ui::text(12., FontWeight::MEDIUM, 1.)
                    .text_color(color)
                    .child(word),
            )
            .id(SharedString::from(format!("mod-status-{}", row.file)));
        // Nothing here grants the permission: say where it is asked for.
        let shown = match left {
            Some(left) => self.with_reason(shown, &left.label()),
            None if word == tr("Missing dependency") => self.with_reason(
                shown,
                &trf(
                    "Missing required dependencies: {deps}",
                    &[("deps", &row.missing_deps.join(", "))],
                ),
            ),
            None if word == tr("Does not fit") && id.is_none() => {
                self.with_reason(shown, refused.map_or("", String::as_str))
            }
            None if word == tr("Unchecked") => self.with_reason(
                shown,
                horizon_launcher::browser::horizon::wasm::not_comparable(),
            ),
            None if word == tr("Needs permission") => self.with_reason(
                shown,
                tr("Native mods need your permission before they build. Build asks you first."),
            ),
            None => shown,
        };
        // A native mod's word opens what its chip says on the old look: how it reaches the game
        // (fits, exact build only, does not fit, did not build) and what can be done.
        let facts = id
            .as_deref()
            // Its menu can turn the mod off: not from a row that may not switch that id.
            .filter(|_| row.shows_route())
            .and_then(|id| {
                native_snapshot
                    .and_then(|snap| self.route_facts_in(id, snap))
                    .map(|facts| (id.to_owned(), facts))
            });
        let Some((id, facts)) = facts else {
            return div().child(shown);
        };
        let open = self.mods.route_open.as_deref() == Some(id.as_str());
        let toggle = id.clone();
        let button = crate::keyboard(
            div()
                .id(SharedString::from(format!("mod-route-{}", row.file)))
                .flex()
                .items_center()
                .h(px(28.))
                .px(px(8.))
                .rounded(px(radius::SMALL))
                .cursor_pointer()
                .bg(facts.color().opacity(if open { 0.2 } else { 0. }))
                .hover(|s| s.bg(white(0.07)))
                .child(shown),
            &self.theme,
        )
        .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
            if this.closed_by_this_press(event) {
                return;
            }
            this.mods.route_open = match this.mods.route_open.as_deref() {
                Some(open) if open == toggle => None,
                _ => Some(toggle.clone()),
            };
            cx.notify();
        }));
        let button = crate::a11y::control(
            SharedString::from(format!("mod-route-{}", row.file)),
            button,
            gpui::Role::Button,
            word,
        );
        let menu = open.then(|| {
            gpui::deferred(
                div().absolute().top(px(32.)).right_0().child(
                    gpui::anchored()
                        .anchor(gpui::Anchor::TopRight)
                        .child(self.route_menu(&id, &facts, cx)),
                ),
            )
            .with_priority(1)
        });
        div().relative().child(button).children(menu)
    }

    /// A local file's switch, with the native consent step for a native one.
    pub(super) fn switch_native_mod(&mut self, native: &native_status::Installed, on: bool) {
        if native.native() && !on && self.settings.native_mods_allowed_at.is_none() {
            self.pending_consent = Some(PendingConsent::Local(
                native_consent::NamedMod::untracked(native.id.clone(), native.display_name()),
            ));
            return;
        }
        let home = self.mods.home();
        let Some(_lock) = horizon_launcher::browser::try_lock_home(&home) else {
            self.mods.message = Some(Err(tr("Wait for the current operation to finish.").into()));
            self.say_switch();
            return;
        };
        self.mods.message = horizon_launcher::browser::java::set_enabled(&home, &native.id, !on)
            .err()
            .map(Err);
        let id = native.id.clone();
        self.mark_switched(!on, |r| r.native.as_ref().is_some_and(|n| n.id == id));
        self.say_switch();
        self.instance_mods_changed();
    }

    /// The ⋮ button and, when open, its menu.
    fn mod_menu(&mut self, row: &ModRow, busy: bool, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let id = format!("mod-menu:{}", row.file);
        let open = self
            .mods
            .route_open
            .as_deref()
            .is_some_and(|o| o.starts_with(&id));
        // The confirmation belongs to the row's state when it started: if a missing file comes
        // back meanwhile, the row asks again before the ordinary Remove, which deletes the file.
        let again = if row.missing {
            format!("{id}:forget")
        } else {
            format!("{id}:remove")
        };
        let confirming = self.mods.route_open.as_deref() == Some(again.as_str());
        let button = ui::icon_button(
            format!("mod-more-{}", row.file),
            trf("More for {name}", &[("name", &row.name)]),
            "more-vertical",
            32.,
            18.,
            radius::SMALL,
            open,
            &t,
        )
        .tooltip(ui::tip(tr("More for this mod")))
        .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
            if this.closed_by_this_press(event) {
                return;
            }
            this.mods.route_open = match this.mods.route_open.as_deref() {
                Some(o) if o.starts_with(&id) => None,
                _ => Some(id.clone()),
            };
            cx.notify();
        }));
        let mut wrap = div().relative().flex_none().child(button);
        if !open {
            return wrap;
        }
        let home = self.mods.home();
        let path = home.join(&row.file);
        let folder = path.parent().map_or(home, |p| p.to_path_buf());
        let item = |name: &str, label: SharedString, note: String, locked: bool| {
            ui::menu_item(format!("mod-menu-{name}"), label, note, locked, &t)
        };
        let mut menu = ui::drop_in("mod-menu", ui::popover(260.))
            .bg(if ui::light() {
                gpui::white().opacity(0.94)
            } else {
                ui::color(0x16112b).opacity(0.94)
            })
            .id("mod-menu")
            .occlude()
            .on_mouse_down_out(cx.listener(|this, _: &MouseDownEvent, _, cx| {
                this.mods.route_open = None;
                cx.notify();
            }));
        if let Some((entry, page)) =
            (row.entry.as_ref()).and_then(|e| Some((e, e.listing()?.to_owned())))
        {
            if let Some(ModDestination::Project(project)) = installed_destination(entry) {
                menu = menu.child(
                    item(
                        "page",
                        tr("Open mod page").into(),
                        trf("{source} page", &[("source", project.source.label())]),
                        false,
                    )
                    .on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            this.mods.route_open = None;
                            this.mods_open_from_home(project.as_ref().clone());
                            cx.notify();
                        },
                    )),
                );
            }
            menu = menu.child(
                item(
                    "external",
                    tr("Open link").into(),
                    tr("The mod's listing in your browser").to_string(),
                    false,
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.mods.route_open = None;
                    cx.open_url(&page);
                    cx.notify();
                })),
            );
        }
        if let Some(origin) = row.native.as_ref().and_then(|n| n.origin.as_ref()) {
            let url = origin.source_url();
            menu = menu.child(
                item(
                    "source",
                    tr("Source").into(),
                    tr("The GitHub repository and commit").to_string(),
                    false,
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.mods.route_open = None;
                    cx.open_url(&url);
                    cx.notify();
                })),
            );
        }
        menu = menu.child(
            item(
                "folder",
                tr("Open folder").into(),
                tr("Where the file is").to_string(),
                false,
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.mods.route_open = None;
                cx.open_with_system(&folder);
                cx.notify();
            })),
        );
        if row.native_id().is_some() {
            menu = menu.child(
                item(
                    "log",
                    tr("View build log").into(),
                    tr("What the last build printed").to_string(),
                    false,
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.mods.route_open = None;
                    this.native_log_open();
                    cx.notify();
                })),
            );
        }
        // What it reaches inside the game: off the row, never hidden (it runs as real code).
        if !row.internals.is_empty() {
            menu = menu.child(item(
                "internals",
                trf(
                    "Uses game internals ({count})",
                    &[("count", &row.internals.len().to_string())],
                )
                .into(),
                row.internals.join(", "),
                true,
            ));
        }
        menu = menu.child(
            item("file", tr("Show file").into(), row.file.clone(), false).on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    this.mods.route_open = None;
                    cx.reveal_path(&path);
                    cx.notify();
                },
            )),
        );
        let label = if confirming {
            tr("Remove for good")
        } else {
            tr("Remove")
        };
        let remove_note = if !row.required_by.is_empty() {
            if confirming {
                trf(
                    "Required by {mods}. Click again to remove.",
                    &[("mods", &row.required_by.join(", "))],
                )
            } else {
                trf("Needed by {mods}", &[("mods", &row.required_by.join(", "))])
            }
        } else {
            tr("Takes it out of this instance").to_string()
        };
        let doomed = row.clone();
        menu = menu.child(
            item("remove", label.into(), remove_note, busy)
                .when(confirming && !row.required_by.is_empty(), |d| {
                    d.text_color(ui::danger())
                })
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if confirming && doomed.missing {
                        this.forget_missing_mods(Some(&doomed.file));
                        this.mods.route_open = None;
                    } else if confirming {
                        this.remove_mod_row(&doomed);
                        this.mods.route_open = None;
                    } else {
                        this.mods.route_open = Some(again.clone());
                    }
                    cx.notify();
                })),
        );
        wrap = wrap.child(
            gpui::deferred(
                div()
                    .absolute()
                    .top(px(34.))
                    .right_0()
                    .child(gpui::anchored().anchor(gpui::Anchor::TopRight).child(menu)),
            )
            .with_priority(1),
        );
        wrap
    }

    /// Takes a mod out of the instance, whatever put it there.
    fn remove_mod_row(&mut self, row: &ModRow) {
        if let Some(entry) = row
            .entry
            .as_ref()
            .filter(|_| row.native.as_ref().is_none_or(|n| n.origin.is_none()))
        {
            // `mods_remove` says what it did itself.
            let project = entry.project.clone();
            let _ = self.mods_remove(&project);
            self.instance_mods.untick(&row.file);
            return;
        }
        let result = self.remove_one_mod(row);
        self.mods.message = Some(result.map(|()| trf("Removed {name}.", &[("name", &row.name)])));
        self.instance_mods.untick(&row.file);
        self.instance_mods_changed();
    }

    /// One row's removal with no message of its own, for Remove selected: a GitHub mod, a
    /// browser entry, a missing entry (list only, no file), or a local file.
    fn remove_one_mod(&mut self, row: &ModRow) -> Result<(), String> {
        let home = self.mods.home();
        let Some(_lock) = horizon_launcher::browser::try_lock_home(&home) else {
            return Err(tr("Wait for the current operation to finish.").into());
        };
        match (&row.native, &row.entry) {
            (Some(n), _) if n.origin.is_some() => github_mods::remove_installed(&home, n),
            (_, Some(e)) if row.missing => forget_missing_result(
                horizon_launcher::browser::installed::forget_missing(&home, e),
                &row.name,
            ),
            (_, Some(e)) => match self.mods.java {
                Some(_) => {
                    horizon_launcher::browser::java_instance::remove(&home, &e.project).map(|_| ())
                }
                None => horizon_launcher::browser::installed::remove(&home, &e.project).map(|_| ()),
            },
            _ => std::fs::remove_file(home.join(row.actual_file())).map_err(|e| e.to_string()),
        }
    }

    /// Remove selected, confirmed: every ticked row leaves the instance, failures are
    /// counted and the first named, and the selection clears either way.
    fn remove_selected_mods(&mut self) {
        let rows: Vec<ModRow> = self
            .instance_mods
            .list
            .iter()
            .filter(|r| self.instance_mods.selected.contains(&r.file))
            .cloned()
            .collect();
        self.instance_mods.selected.clear();
        self.instance_mods.confirm_remove_selected = false;
        let mut removed = 0usize;
        let mut failures: Vec<String> = Vec::new();
        for row in &rows {
            match self.remove_one_mod(row) {
                Ok(()) => removed += 1,
                Err(error) => failures.push(format!("{}: {error}", row.name)),
            }
        }
        self.mods.message = Some(if failures.is_empty() {
            Ok(trf(
                "Removed {count} mods.",
                &[("count", &removed.to_string())],
            ))
        } else {
            Err(trf(
                "Removed {removed} mods; {failed} could not be removed: {error}",
                &[
                    ("removed", &removed.to_string()),
                    ("failed", &failures.len().to_string()),
                    ("error", &failures[0]),
                ],
            ))
        });
        self.mods.reload_installed();
        self.mods.reset_lists();
        self.instance_mods_changed();
    }
}

fn forget_missing_result(result: Result<bool, String>, name: &str) -> Result<(), String> {
    match result {
        Ok(true) => Ok(()),
        Ok(false) => Err(trf(
            "Kept, as its file changed since the list was read: {mods}",
            &[("mods", name)],
        )),
        Err(error) => Err(error),
    }
}

#[derive(Clone, Debug, PartialEq)]
enum ModDestination {
    Project(Box<Project>),
    External(String),
}

/// Where an installed entry's name leads: its page in the launcher, or its listing in the web
/// browser when the launcher can't ask its source (CurseForge). None without a listing.
fn installed_destination(entry: &installed::Entry) -> Option<ModDestination> {
    let listing = entry.listing()?;
    Some(match browser::source(entry.source) {
        Some(_) => ModDestination::Project(Box::new(installed_project(entry))),
        None => ModDestination::External(listing.to_owned()),
    })
}

/// What the installed list kept of a project, for its page to look the rest up.
fn installed_project(entry: &installed::Entry) -> Project {
    Project {
        source: entry.source,
        id: entry.project.clone(),
        slug: entry.slug.clone(),
        title: entry.title.clone(),
        summary: String::new(),
        author: String::new(),
        downloads: 0,
        page: entry.page.clone(),
        icon: None,
        license: String::new(),
        kind: entry.kind,
        game_versions: Vec::new(),
        loaders: Vec::new(),
        built_for: None,
        blocked: None,
    }
}

/// Find mods: the Mods page, to add some to this instance.
fn find_mods(cx: &mut Context<Launcher>) -> Listener<ClickEvent> {
    Box::new(cx.listener(|this, _: &ClickEvent, _, cx| {
        this.go(Page::Mods);
        cx.notify();
    }))
}

/// What a Horizon mod is (Native, WebAssembly, Content), as the old look's badge says it: a
/// native one is real code, never hidden.
fn kind_pill(kind: ModKind) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .h(px(20.))
        .px(px(8.))
        .rounded_full()
        .bg(white(0.07))
        .child(ui::text(11., FontWeight::MEDIUM, 0.6).child(kind.label()))
}

impl Launcher {
    /// Under Home's head: a build that stopped or was refused, with its remedy, even when the
    /// Mods tab is not the one open (Build and play starts from the Play button).
    pub(super) fn glass_build_notice(&mut self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let mine = self
            .selected_instance()
            .is_some_and(|i| self.native_for.as_deref() == Some(i.id.as_str()));
        if !mine || (self.native_error.is_none() && self.native_worlds.is_none()) {
            return None;
        }
        // The tab the strip has open, not the one asked for: right after startup that is
        // Overview, which the glass look doesn't have, and Installed mods is open with the card
        // in it (#25695) -- once its list is drawn, and it stays drawn while it is read again;
        // during the first read, or when it isn't there to read, this one stays.
        let shown = self.home_tab_list(cx).into_iter().map(|(tab, _)| tab);
        let open = crate::glass_home_tabs::open_tab(shown, self.home_tab);
        let m = &self.instance_mods;
        if !notice_above_tabs(open, m.listed() && !m.list.is_empty()) {
            return None;
        }
        let card = self.native_build(cx)?;
        // Its own id, so its buttons are never the same elements as a card drawn elsewhere.
        Some(
            crate::glass::plate(radius::PANEL)
                .id("glass-build-notice")
                .p(px(20.))
                .child(card),
        )
    }
}

/// Whether the build notice goes above Home's tabs: not while Installed mods is `open` with its
/// list drawn (`mods_listed`), which carries the same card (`glass_instance_mods`).
fn notice_above_tabs(open: home_tabs::HomeTab, mods_listed: bool) -> bool {
    !(open == home_tabs::HomeTab::Mods && mods_listed)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One build card on Home: the tab's while Installed mods is open with its list drawn,
    /// the one above the tabs otherwise, a list still being read included (#25695).
    #[test]
    fn the_build_notice_goes_above_the_tabs_only_while_the_mods_tab_has_no_card() {
        use home_tabs::HomeTab::*;
        assert!(!notice_above_tabs(Mods, true));
        assert!(notice_above_tabs(Mods, false), "the list is being read");
        assert!(notice_above_tabs(Worlds, true));
    }

    /// A switch reads the list again with its rows still up, and the tab keeps its card under
    /// them: a second one must not appear above the tabs.
    #[gpui::test]
    fn a_switch_adds_no_second_build_card_above_the_tabs(cx: &mut gpui::TestAppContext) {
        const CHILD: &str = "HORIZON_SWITCH_BUILD_NOTICE_TEST";
        if std::env::var_os(CHILD).is_none() {
            crate::launcher_messages::tests::run_status_test(
                "glass_home_mods::tests::a_switch_adds_no_second_build_card_above_the_tabs",
                CHILD,
                "Player",
            );
            return;
        }
        let sdk = tempfile::tempdir().unwrap();
        std::env::set_var("HORIZON_DIST", "offline");
        std::env::set_var("HORIZON_SDK_BASE", sdk.path());
        // Not the specimen page the harness opens on: the Installed mods tab.
        std::env::set_var("HORIZON_LAUNCHER_PAGE", "instance-mods");
        crate::instance_mods::tests::two_native_mods();
        // The card is about a version that is installed.
        let version = "nightly-2026-12-30-aaaaaaa";
        let dir = crate::backend::version_dir(version);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(".installed"), "").unwrap();
        let instance = crate::instances::selected().id;
        crate::instances::pin_installed_version(&instance, Some(version)).unwrap();
        let (launcher, cx) = cx.add_window_view(Launcher::new);
        cx.run_until_parked();
        launcher.update(cx, |this, cx| {
            this.native_for = this.selected_instance().map(|i| i.id.clone());
            this.native_error = Some("The build stopped.".into());
            assert!(
                this.glass_build_notice(cx).is_none(),
                "the tab has the card"
            );
            this.instance_mods_changed();
            assert!(
                this.glass_build_notice(cx).is_none(),
                "the tab keeps its card"
            );
            // With no list drawn the card has nowhere else to be.
            this.instance_mods = Default::default();
            assert!(this.glass_build_notice(cx).is_some());
        });
    }

    /// The launcher can't ask CurseForge for a project's page, so its listing opens in the browser.
    #[test]
    fn an_installed_name_opens_in_the_launcher_only_where_its_source_answers() {
        let destination = |source: &str, page: &str| {
            let entry = serde_json::from_value(serde_json::json!({
                "source": source, "project": "a", "slug": "a", "title": "A", "kind": "mod",
                "version": "1", "number": "1", "file": "mods/a.jar", "checksum": "", "page": page,
            }))
            .unwrap();
            installed_destination(&entry)
        };
        for (source, page) in [
            ("modrinth", "https://modrinth.com/mod/a"),
            ("horizon", "https://playhorizon.dev/mods/a"),
        ] {
            assert!(matches!(
                destination(source, page),
                Some(ModDestination::Project(p)) if p.id == "a"
            ));
        }
        let page = "https://www.curseforge.com/minecraft/mc-mods/a";
        assert_eq!(
            destination("curse-forge", page),
            Some(ModDestination::External(page.into()))
        );
        assert_eq!(destination("curse-forge", "https://example.com/a"), None);
    }

    #[test]
    fn kept_missing_row_maps_to_changed_error() {
        assert_eq!(forget_missing_result(Ok(true), "back"), Ok(()));
        let kept = forget_missing_result(Ok(false), "back").unwrap_err();
        assert!(kept.contains("back"), "{kept}");
        assert_eq!(
            forget_missing_result(Err("disk error".into()), "back"),
            Err("disk error".to_string())
        );
    }
}
