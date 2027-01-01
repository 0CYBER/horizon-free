//! The Mods page in the glass look: the mockup's `ModsView`. The page's tabs on the right of its
//! title, then two glass cards: the search and the list of what it found (icon, name, author,
//! summary, then downloads for the registry's and how it runs for Modrinth's, a tick on what the
//! instance has), and the picked project's card (its
//! icon, name, line, summary, what it may do, downloads, and Install in or Remove from the
//! instance).
//!
//! The page is by kind (mods, modpacks, resource packs, shader packs, data packs); each kind
//! searches its own source. Resource packs, shader packs and data packs can switch between
//! Horizon and Modrinth. A Java instance's supported files come from Modrinth. Kept in the mockup's
//! patterns: Show everything, the filters, which instance or world installs go to (under the
//! search); the
//! project's page, its rating and why it runs or not (in the project's card); adding a native mod
//! from GitHub, the instance's installed list and its native build, imported modpacks and the
//! install's progress (cards under the two).

use super::*;
use crate::glass_ui::{self as ui, white};
use horizon_theme::glass::{ink, radius};

/// The project card's width (`lg:grid-cols-[minmax(0,1fr)_360px]`).
const DETAIL: f32 = 360.;

impl Launcher {
    /// The search's placeholder: the registry's count when it is listed whole.
    pub(super) fn mods_placeholder(&self) -> SharedString {
        let m = &self.mods;
        let registry = m.source() == SourceId::Horizon;
        if registry
            && m.kind == PackKind::Mod
            && m.searched
            && m.error.is_none()
            && m.text.text().is_empty()
        {
            if let Some(total) = m.total {
                return trf(
                    "Search {count} Horizon mods",
                    &[("count", &total.to_string())],
                )
                .into();
            }
            if m.next_offset.is_some() {
                return tr("Search Horizon mods").into();
            }
            trf(
                "Search {count} Horizon mods",
                &[("count", &m.results.len().to_string())],
            )
            .into()
        } else {
            tr("Search, then Enter").into()
        }
    }

    pub(super) fn glass_mods_page(&mut self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let instance = self
            .selected_instance()
            .map_or_else(|| "Horizon".to_owned(), |i| i.name.clone());
        let head = ui::page_head(
            tr("Mods"),
            trf(
                "Everything you install goes into {instance}. Pick another instance on the left to fill that one.",
                &[("instance", &instance)],
            ),
        )
        .pt_0()
        .mb_0();
        let open = self.mods.kind;
        let active = KINDS.iter().position(|(k, _, _)| *k == open).unwrap_or(0);
        let items: Vec<_> = KINDS
            .into_iter()
            .map(|(kind, label, _)| {
                small_tab(format!("mods-tab-{label}").into(), label, kind == open, &t)
                    .child(tr(label).to_string())
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.mods_set_kind(kind);
                        cx.notify();
                    }))
            })
            .collect();
        let tabs = ui::pill_strip(
            "mods-kinds",
            active,
            32.,
            0.,
            div().flex().flex_none().items_center().gap(px(4.)),
            items,
        )
        .flex_none();
        let wide = self.window_width >= crate::glass_home::SIDE_BY_SIDE;
        let header = if wide {
            div()
                .flex()
                .flex_row()
                .items_end()
                .justify_between()
                .gap(px(20.))
                .pt(px(40. - crate::glass::CONTENT_INSET))
                .mb(px(28.))
                .child(head.min_w_0())
                .child(tabs)
        } else {
            div()
                .flex()
                .flex_col()
                .items_start()
                .gap(px(16.))
                .pt(px(40. - crate::glass::CONTENT_INSET))
                .mb(px(28.))
                .child(head.w_full().min_w_0())
                .child(crate::pad_nav::viewport_scope(
                    tabs.id("mods-kind-tabs")
                        .w_full()
                        .overflow_x_scroll()
                        .on_scroll(|_, _, cx| cx.stop_propagation()),
                ))
        };

        // A project's own page replaces the two cards, as before.
        if let Some(project) = self.mods_project_page(cx) {
            return div().flex().flex_col().child(header).child(
                crate::glass::plate(radius::PANEL)
                    .p(px(20.))
                    .children(self.mods_busy_plate())
                    .child(project),
            );
        }

        let source_controls = self.mods_source_switch(cx).map(|switch| {
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(16.))
                .child(switch)
                .when(self.mods.can_show_everything(), |d| {
                    d.child(self.mods_compatibility_toggle(cx))
                })
        });
        let search = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .flex_1()
                    .min_w(px(220.))
                    .child(self.mods_field(cx)),
            )
            .when(self.mods.can_filter_build(), |d| {
                d.child(self.mods_compatibility_toggle(cx))
            })
            .child(
                div()
                    .flex()
                    .flex_none()
                    .gap(px(8.))
                    .child(self.glass_mods_sort(cx))
                    .child(self.mods_filters_trigger(cx)),
            );
        let toolbar = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .px(px(4.))
            .pt(px(4.))
            .pb(px(12.))
            .child(search)
            .children(source_controls)
            .children(self.mods_filters_body(cx))
            .children(self.mods_target_line(cx))
            .children(self.mods_left_out_note());
        let list = crate::glass::plate(radius::PANEL)
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .p(px(8.))
            .child(toolbar)
            .child(self.glass_mods_list(cx));
        // The card stays in view as the list scrolls (`lg:sticky lg:top-0`, `sticky.rs`).
        let detail = self.glass_mod_detail(&instance, cx).map(|d| {
            let down = self.mods_sticky.offset(&self.content_scroll.handle);
            d.flex_none()
                .when(wide, |d| d.w(px(DETAIL)).top(px(down)))
                .when(!wide, |d| d.w_full())
                .child(self.mods_sticky.panel())
        });
        let cards = div()
            .relative()
            .flex()
            .when(wide, |d| d.flex_row().items_start().gap(px(10.)))
            .when(!wide, |d| d.flex_col().gap(px(10.)))
            .child(self.mods_sticky.row(&self.content_scroll.handle))
            .child(list)
            .children(detail);

        // What the mockup doesn't have, as cards under the two.
        let card = |inner: Div| crate::glass::plate(radius::PANEL).p(px(20.)).child(inner);
        let mut more: Vec<Div> = Vec::new();
        more.extend(self.mods_busy_plate().into_iter().map(card));
        if self.mods.kind == PackKind::Modpack {
            more.push(card(self.imported_packs(cx)));
        }
        if self.mods.kind == PackKind::Mod && self.mods.java.is_none() {
            more.push(card(self.github_panel(cx)));
        }
        more.extend(self.mods_installed_list(cx).map(card));
        div().flex().flex_col().child(header).child(cards).child(
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .mt(px(10.))
                .children(more),
        )
    }

    /// The sort picker matches the search field's height and opens above the results.
    fn glass_mods_sort(&mut self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let sorts = self.mods_sorts();
        let current = self.mods.browse.filters.sort;
        // A sort the source can't do (Follows, picked on Modrinth) reads as the default.
        let shown = sorts
            .iter()
            .find(|(value, _)| *value == current)
            .or(sorts.first())
            .map(|(value, _)| *value);
        let name = sorts
            .iter()
            .find(|(value, _)| Some(*value) == shown)
            .map_or("", |(_, label)| *label);
        let open = self.mods.browse.sort_menu;
        let button = ui::picker(
            "mods-sort",
            trf("Sort by: {order}", &[("order", tr(name))]),
            ui::FIELD_HEIGHT,
            open,
            &t,
        )
        .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
            if this.closed_by_this_press(event) {
                return;
            }
            this.mods.browse.sort_menu = !this.mods.browse.sort_menu;
            cx.notify();
        }));
        let mut wrap = div().relative().flex_none().child(button);
        if open {
            let mut menu = ui::drop_in("mods-sort-menu", ui::popover(220.))
                .id("mods-sort-menu")
                .occlude()
                .on_mouse_down_out(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.mods.browse.sort_menu = false;
                    this.menu_closed_at = Some(event.position);
                    cx.notify();
                }));
            for &(value, label) in &sorts {
                menu = menu.child(
                    ui::pick_row(
                        SharedString::from(format!("mods-sort-pick-{label}")),
                        tr(label).to_string(),
                        Some(value) == shown,
                        &t,
                    )
                    .on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            this.mods.browse.sort_menu = false;
                            this.mods_filter(|f| f.sort = value);
                            cx.notify();
                        },
                    )),
                );
            }
            wrap = wrap.child(
                gpui::deferred(
                    div()
                        .absolute()
                        .top(px(ui::FIELD_HEIGHT + 8.))
                        .left_0()
                        .child(menu),
                )
                .with_priority(1),
            );
        }
        wrap
    }

    /// A quiet line under Horizon's mod list when the registry holds mods this Horizon can't
    /// use yet (made for the earlier mod system), with how many.
    fn mods_left_out_note(&self) -> Option<Div> {
        let m = &self.mods;
        if m.source() != SourceId::Horizon || m.kind != PackKind::Mod {
            return None;
        }
        let count = browser::horizon::projects_left_out().filter(|n| *n > 0)?;
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(ui::icon("information-circle", 14., white(ink::QUIET)))
                .child(ui::text(13., FontWeight::NORMAL, ink::QUIET).child(trf(
                    "{count} more mods made for Horizon's earlier mod system are hidden until their authors update them.",
                    &[("count", &count.to_string())],
                ))),
        )
    }

    /// The search's results as the mockup's rows (`ROW`): a click picks one for the card beside.
    fn glass_mods_list(&mut self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let m = &self.mods;
        if let Some(e) = &m.error {
            // A failed search stays as an amber card: what happened in plain words, Try again,
            // and the error's own words on request.
            let details = m.error_details;
            let horizon = m.source() == SourceId::Horizon;
            let what = if horizon {
                tr("Couldn't load Horizon's mod list.")
            } else {
                tr("The search didn't go through.")
            };
            let mut actions = div()
                .flex()
                .flex_wrap()
                .gap(px(8.))
                .child(self.mods_retry_button(cx));
            actions = actions.child(
                button(
                    "mods-error-details",
                    if details { "Hide details" } else { "Details" },
                    Kind::Ghost,
                    &t,
                )
                .aria_expanded(details)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.mods.error_details = !this.mods.error_details;
                    cx.notify();
                })),
            );
            return div()
                .flex()
                .items_start()
                .gap(px(10.))
                .m(px(8.))
                .px(px(14.))
                .py(px(12.))
                .rounded(px(radius::ROW))
                .child(ui::dot(ui::Tone::Warn).mt(px(6.)))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(8.))
                        .child(ui::text(14., FontWeight::MEDIUM, ink::FULL).child(what))
                        .children(details.then(|| {
                            ui::text(12.5, FontWeight::NORMAL, ink::QUIET).child(e.clone())
                        }))
                        .child(actions),
                );
        }
        let shown = m.shown();
        if shown.is_empty() {
            let line = if m.kind == PackKind::Shader && m.java.is_some() {
                tr("Shader packs for Java instances aren't supported yet.").to_string()
            } else if m.searching || !m.searched {
                tr("Searching…").to_string()
            } else if !m.results.is_empty() {
                tr("Nothing found that runs in Horizon. Show everything lists the rest.")
                    .to_string()
            } else if let Some(target) = m.java_for(m.kind) {
                trf(
                    "Nothing found for {target}.",
                    &[("target", &target.describe(m.kind))],
                )
            } else if !m.text.text().trim().is_empty() {
                trf(
                    "Nothing matches “{query}”.",
                    &[("query", m.text.text().trim())],
                )
            } else if m.source() == SourceId::Horizon {
                tr("Nothing in Horizon's registry matches yet.").to_string()
            } else if m.everything || !m.can_show_everything() {
                tr("Nothing found.").to_string()
            } else {
                tr("Nothing found that runs in Horizon. Show everything lists the rest.")
                    .to_string()
            };
            let line = ui::text(14., FontWeight::NORMAL, 0.6)
                .px(px(16.))
                .py(px(24.))
                .child(line);
            return self.glass_mods_pagination(div().flex().flex_col().child(line), cx);
        }
        let picked = self.mods.picked_project().map(|p| p.id);
        // Registry pages add up behind More: only the rows near the view are built (`cull`).
        let (rows, scroll) = (
            self.mods.results_list.clone(),
            self.content_scroll.handle.clone(),
        );
        let total = shown.len();
        let row = |i: usize| {
            let p = self.mods.results[shown[i]].clone();
            let icon = self.mods_icon(&p, 40., 8.);
            let m = &self.mods;
            let installed = m.entry(&p).is_some();
            let busy = m.busy.as_ref().is_some_and(|b| b.0 == p.id);
            let checking = m.checking(&p);
            let can_install =
                !installed && !checking && m.busy.is_none() && m.support(&p).installable();
            // Installed comes in where the button was: a fade and a slide from the right.
            let arrived = motion::became(
                &format!("mods-row-installed-{}", p.id),
                installed,
                motion::SPRING,
            );
            let action: AnyElement = if installed {
                div()
                    .relative()
                    .left(px(10. * (1. - arrived)))
                    .opacity(arrived.clamp(0., 1.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .px(px(8.))
                    .child(ui::dot(ui::Tone::Live))
                    .child(
                        ui::text(13., FontWeight::MEDIUM, ink::FULL)
                            .text_color(ui::live())
                            .child(tr("Installed")),
                    )
                    .into_any_element()
            } else if busy && !checking {
                let fraction = m.busy.as_ref().map(|b| b.2);
                ui::progress_button(
                    format!("mods-row-install-{}", p.id),
                    tr("Installing…"),
                    fraction,
                    32.,
                )
                .into_any_element()
            } else if busy || checking || m.support(&p).installable() {
                let label = if installed {
                    tr("Installed")
                } else if checking {
                    tr("Checking…")
                } else if busy {
                    tr("Installing…")
                } else if p.kind == PackKind::Modpack {
                    tr("Import as an instance")
                } else {
                    tr("Install")
                };
                let known = p.clone();
                ui::quiet(
                    SharedString::from(format!("mods-row-install-{}", p.id)),
                    label,
                    32.,
                    &t,
                )
                .flex_none()
                .when(!can_install, |d| d.opacity(0.5).cursor_default())
                .when(can_install, |d| {
                    d.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        this.mods_install(InstallRequest::Browse(Box::new(known.clone())));
                        cx.notify();
                    }))
                })
                .into_any_element()
            } else {
                ui::text(13., FontWeight::MEDIUM, 0.6)
                    .flex_none()
                    .child(m.fit_label(&p).unwrap_or_default())
                    .into_any_element()
            };
            // The registry's rows end with downloads, the others' with how they run (`compat`).
            let right = if p.source == SourceId::Horizon {
                ui::text(13., FontWeight::NORMAL, 0.5)
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .children(super::mods_page::github_stars(&p.id, &t))
                    .child(count(p.downloads).to_uppercase())
            } else {
                let support = m.support(&p);
                let tone = match support {
                    Support::Works => ui::live(),
                    Support::Partial(_) => ui::warn(),
                    Support::No(_) => white(0.4),
                };
                ui::text(13., FontWeight::MEDIUM, ink::FULL)
                    .text_color(tone)
                    .child(tr(support.label()))
            };
            let mut summary_line = match p.built_for() {
                Some(target) => format!("{target} · {}", p.summary),
                None => p.summary.clone(),
            };
            if p.source == SourceId::Horizon {
                let n = browser::horizon::companion_count(&p.id);
                if n > 0 {
                    summary_line.push_str(&format!(
                        " · {}",
                        trf("{count} companion packages", &[("count", &n.to_string())])
                    ));
                }
            }
            let id = p.id.clone();
            ui::row(
                SharedString::from(format!("mods-row-{}", p.id)),
                picked.as_deref() == Some(p.id.as_str()),
                12.,
                &t,
            )
            .px(px(12.))
            .py(px(10.))
            .child(div().flex_none().size(px(40.)).child(icon))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap(px(8.))
                            .min_w_0()
                            .child(
                                ui::text(14., FontWeight::MEDIUM, ink::FULL)
                                    .truncate()
                                    .child(p.title.clone()),
                            )
                            .child(ui::text(13., FontWeight::NORMAL, 0.5).truncate().child(
                                match p.kind {
                                    PackKind::Mod | PackKind::Shader => p.author.clone(),
                                    _ => tr(kind_name(p.kind)).to_string(),
                                },
                            )),
                    )
                    .child(
                        ui::text(13., FontWeight::NORMAL, 0.6)
                            .truncate()
                            .child(summary_line),
                    ),
            )
            .child(right.flex_none())
            .child(action)
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.mods.picked = Some(id.clone());
                this.mods.confirm_remove = None;
                cx.notify();
            }))
        };
        let list = div()
            .flex()
            .flex_col()
            .child(rows.column(&scroll, total, 0., |_| false, row));
        self.glass_mods_pagination(list, cx)
    }

    /// Pagination controls under `list` when results span multiple pages.
    fn glass_mods_pagination(&self, mut list: Div, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let Some(p) = self.mods.pagination() else {
            return list;
        };
        let searching = self.mods.searching;
        let current = p.page;

        let prev = ui::quiet("mods-page-prev", tr("Previous"), 32., &t)
            .when(!p.can_prev, |d| d.opacity(0.4).cursor_default())
            .when(p.can_prev, |d| {
                d.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.mods_go_page(current.saturating_sub(1));
                    cx.notify();
                }))
            });

        let mut controls = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(4.))
            .child(prev);

        for item in p.items {
            match item {
                PageItem::Ellipsis => {
                    controls = controls.child(
                        ui::text(13., FontWeight::NORMAL, 0.45)
                            .px(px(6.))
                            .child("…"),
                    );
                }
                PageItem::Page(target) => {
                    let label = (target + 1).to_string();
                    let id = SharedString::from(format!("mods-page-{target}"));
                    if target == current {
                        controls = controls.child(
                            div()
                                .id(id)
                                .flex()
                                .flex_none()
                                .items_center()
                                .justify_center()
                                .min_w(px(32.))
                                .h(px(32.))
                                .px(px(8.))
                                .rounded(px(radius::CONTROL))
                                .bg(ui::paper())
                                .text_color(ui::on_paper())
                                .font_family(horizon_theme::glass::FONT)
                                .text_size(px(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(label),
                        );
                    } else {
                        controls = controls.child(
                            ui::quiet(id, label, 32., &t)
                                .min_w(px(32.))
                                .px(px(8.))
                                .when(searching, |d| d.opacity(0.4).cursor_default())
                                .when(!searching, |d| {
                                    d.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        this.mods_go_page(target);
                                        cx.notify();
                                    }))
                                }),
                        );
                    }
                }
            }
        }

        let next = ui::quiet("mods-page-next", tr("Next"), 32., &t)
            .when(!p.can_next, |d| d.opacity(0.4).cursor_default())
            .when(p.can_next, |d| {
                d.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.mods_go_page(current + 1);
                    cx.notify();
                }))
            });
        controls = controls.child(next);

        let indicator = ui::text(12.5, FontWeight::NORMAL, 0.55)
            .font_family(theme::MONO)
            .child(p.indicator);

        list = list.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .px(px(12.))
                .py(px(10.))
                .border_t_1()
                .border_color(white(0.06))
                .child(controls)
                .child(indicator),
        );
        list
    }

    /// The picked project's card (`ModDetail`).
    fn glass_mod_detail(&mut self, instance: &str, cx: &mut Context<Self>) -> Option<Div> {
        let t = self.theme;
        let p = self.mods.picked_project()?;
        if p.source != SourceId::Horizon {
            self.mods_ensure_details(&p);
        }
        let details_failed =
            p.source != SourceId::Horizon && self.mods.browse.details_failed(p.source, &p.id);
        let icon = self.mods_icon(&p, 64., 12.);
        let m = &self.mods;
        let fallback;
        let deps = if let Some(about) = m.about(&p) {
            about.dependencies.as_slice()
        } else if p.source == SourceId::Horizon {
            fallback = browser::horizon::project_dependencies(&p.id);
            &fallback[..]
        } else {
            m.browse
                .cached_details(p.source, &p.id)
                .map(|d| d.dependencies.as_slice())
                .unwrap_or_default()
        };
        let support = m.support(&p);
        let entry = m.entry(&p).cloned();
        let busy = m.busy.as_ref().map(|b| b.0.clone());
        let fraction = m.busy.as_ref().map(|b| b.2);
        let checking = m.checking(&p);
        let mut by = Vec::new();
        if !p.author.is_empty() {
            by.push(trf("by {author}", &[("author", &p.author)]));
        }
        if let Some(source) = p.source.shown_for(&p.id) {
            by.push(trf("from {source}", &[("source", source)]));
        }
        if !p.license.is_empty() {
            by.push(p.license.clone());
        }
        let (tone, reason) = match &support {
            Support::Works => (ui::live(), None),
            Support::Partial(_) => (ui::warn(), support.reason()),
            Support::No(_) => (white(0.55), support.reason()),
        };
        let about = m.about(&p).map(|about| about.lines.join(" · "));
        let registry = about.is_some();

        let remove_warning = entry.as_ref().and_then(|e| {
            let confirming = m.confirm_remove.as_deref() == Some(e.project.as_str());
            if !confirming {
                return None;
            }
            let statuses = m.dep_statuses();
            let idx = m
                .installed
                .iter()
                .position(|x| x.source == e.source && x.project == e.project)?;
            let req_by = &statuses.get(idx)?.required_by;
            (!req_by.is_empty()).then(|| {
                trf(
                    "Required by {mods}. Removing it may break them.",
                    &[("mods", &req_by.join(", "))],
                )
            })
        });
        let deps_section = if !deps.is_empty() {
            Some(self.glass_detail_dependencies(
                p.source,
                deps,
                entry.is_none() && support.installable(),
                cx,
            ))
        } else if details_failed {
            let retry_project = p.clone();
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        ui::text(12., FontWeight::NORMAL, 0.55)
                            .child(tr("Couldn't load dependencies.")),
                    )
                    .child(
                        ui::link(
                            SharedString::from(format!("mods-detail-retry-deps-{}", p.id)),
                            tr("Retry"),
                            &t,
                        )
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                this.mods_retry_details(&retry_project);
                                cx.notify();
                            },
                        )),
                    ),
            )
        } else {
            None
        };

        // The action: Remove (then Remove for good), Install or Import, or why not.
        let button: AnyElement = if let Some(e) = &entry {
            let confirming = m.confirm_remove.as_deref() == Some(e.project.as_str());
            let id = e.project.clone();
            ui::quiet(
                SharedString::from(format!("mods-detail-remove-{}", p.id)),
                if confirming {
                    tr("Remove for good").to_string()
                } else {
                    trf("Remove from {instance}", &[("instance", instance)])
                },
                44.,
                &t,
            )
            .w_full()
            .when(confirming, |d| d.text_color(ui::danger()))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.mods_remove_click(id.clone());
                cx.notify();
            }))
            .into_any_element()
        } else if checking {
            ui::quiet("mods-detail-wait", tr("Checking…"), 44., &t)
                .w_full()
                .opacity(0.6)
                .into_any_element()
        } else if busy.as_deref() == Some(p.id.as_str()) {
            ui::progress_button("mods-detail-wait", tr("Installing…"), fraction, 44.)
                .w_full()
                .into_any_element()
        } else if support.installable() {
            let label = if p.kind == PackKind::Modpack {
                tr("Import as an instance").to_string()
            } else {
                trf("Install in {instance}", &[("instance", instance)])
            };
            let known = p.clone();
            ui::solid(
                SharedString::from(format!("mods-detail-install-{}", p.id)),
                label,
                44.,
                14.,
                &t,
            )
            .w_full()
            .when(busy.is_some(), |d| d.opacity(0.5))
            .when(busy.is_none(), |d| {
                d.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.mods_install(InstallRequest::Browse(Box::new(known.clone())));
                    cx.notify();
                }))
            })
            .into_any_element()
        } else {
            ui::quiet(
                "mods-detail-cannot",
                m.fit_label(&p).unwrap_or_else(|| tr(support.label())),
                44.,
                &t,
            )
            .w_full()
            .opacity(0.5)
            .into_any_element()
        };
        let part_of = (p.source == SourceId::Horizon)
            .then(|| browser::horizon::primary_title(&p.id))
            .flatten();
        let mut components: Vec<Div> = Vec::new();
        if p.source == SourceId::Horizon {
            for c in browser::horizon::companion_projects(&p.id) {
                let mut right = div().flex_none();
                if m.entry(&c).is_some() {
                    right = right.child(
                        ui::text(13., FontWeight::MEDIUM, ink::FULL)
                            .text_color(ui::live())
                            .child(tr("Installed")),
                    );
                } else if m.support(&c).installable() {
                    let known = c.clone();
                    let install = ui::quiet(
                        SharedString::from(format!("mods-detail-companion-{}", c.id)),
                        tr("Install"),
                        32.,
                        &t,
                    )
                    .when(busy.is_some(), |d| d.opacity(0.5))
                    .when(busy.is_none(), |d| {
                        d.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.mods_install(InstallRequest::Companion(Box::new(known.clone())));
                            cx.notify();
                        }))
                    })
                    .into_any_element();
                    right = right.child(install);
                } else if let Some(why) = &c.blocked {
                    right = right.child(ui::text(12., FontWeight::NORMAL, 0.65).child(why.clone()));
                }
                components.push(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .mt(px(8.))
                        .child(
                            ui::text(13., FontWeight::NORMAL, 0.75)
                                .flex_1()
                                .min_w_0()
                                .child(c.title.clone()),
                        )
                        .child(right),
                );
            }
        }
        let open = p.clone();
        Some(
            crate::glass::plate(radius::PANEL)
                .flex()
                .flex_col()
                .p(px(24.))
                .child(div().size(px(64.)).child(icon))
                .child(
                    div()
                        .mt(px(20.))
                        .font_family(horizon_theme::glass::DISPLAY_FONT)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(24.))
                        .line_height(px(30.))
                        .text_color(white(ink::FULL))
                        .child(p.title.clone()),
                )
                .child(
                    ui::text(13., FontWeight::NORMAL, 0.55)
                        .mt(px(4.))
                        .child(by.join(" · ")),
                )
                .children(part_of.map(|title| {
                    ui::text(13., FontWeight::NORMAL, 0.55)
                        .mt(px(4.))
                        .child(trf("Part of {title}", &[("title", &title)]))
                }))
                .children(components)
                .children(
                    (p.source == SourceId::Horizon)
                        .then(|| stars(&p.id, &t))
                        .flatten()
                        .map(|s| s.mt(px(8.))),
                )
                .child(
                    ui::text(14., FontWeight::NORMAL, 0.75)
                        .mt(px(16.))
                        .line_height(px(22.4))
                        .child(p.summary.clone()),
                )
                .children(about.map(|a| {
                    ui::text(13., FontWeight::NORMAL, 0.55)
                        .mt(px(16.))
                        .line_height(px(20.))
                        .child(a)
                }))
                .child(
                    div()
                        .mt(px(16.))
                        .text_size(px(14.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(tone)
                        .child(m.fit_label(&p).map(str::to_owned).unwrap_or_else(|| {
                            trf("{support} in Horizon", &[("support", tr(support.label()))])
                        })),
                )
                .children(reason.map(|r| {
                    ui::text(13., FontWeight::NORMAL, 0.55)
                        .mt(px(4.))
                        .child(r.to_string())
                }))
                .child(
                    ui::text(13., FontWeight::NORMAL, 0.55)
                        .mt(px(16.))
                        .child(trf(
                            "{count} downloads",
                            &[("count", &super::thousands(p.downloads))],
                        )),
                )
                .children(deps_section.map(|d| d.mt(px(16.))))
                .children(remove_warning.map(|warn| {
                    ui::text(13., FontWeight::MEDIUM, 1.)
                        .mt(px(16.))
                        .text_color(ui::warn())
                        .child(warn)
                }))
                .child(div().mt(px(24.)).child(button))
                .child(
                    div().flex().justify_center().mt(px(12.)).child(
                        ui::link(
                            SharedString::from(format!("mods-detail-page-{}", p.id)),
                            tr("Open mod page"),
                            &t,
                        )
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                this.mods_open(open.clone());
                                cx.notify();
                            },
                        )),
                    ),
                )
                // A registry mod: the rules it was listed under.
                .when(registry, |d| {
                    d.child(
                        div().flex().justify_center().mt(px(4.)).child(
                            ui::link("mods-detail-policy", tr("Horizon's mod policy"), &t)
                                .on_click(|_, _, cx| cx.open_url(browser::horizon::POLICY)),
                        ),
                    )
                }),
        )
    }

    fn glass_detail_dependencies(
        &self,
        source: SourceId,
        deps: &[browser::Dependency],
        can_install: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        use browser::DependencyKind;
        let groups = [
            (DependencyKind::Required, ui::warn()),
            (DependencyKind::Optional, white(0.6)),
            (DependencyKind::Incompatible, ui::danger()),
        ];
        let has_uninstalled_required = can_install
            && deps.iter().any(|d| {
                d.kind == DependencyKind::Required && !self.dependency_is_installed(source, &d.id)
            });
        let pill = |label: &str, color: Hsla| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .h(px(20.))
                .px(px(7.))
                .rounded_full()
                .bg(white(0.08))
                .child(
                    ui::text(11., FontWeight::MEDIUM, 1.)
                        .text_color(color)
                        .child(label.to_owned()),
                )
        };
        let mut section = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(ui::text(12., FontWeight::MEDIUM, 0.55).child(tr("Dependencies")));
        if has_uninstalled_required {
            section = section.child(
                ui::text(12., FontWeight::NORMAL, 0.55)
                    .child(tr("Required dependencies are installed automatically.")),
            );
        }
        for (kind, color) in groups {
            for dep in deps.iter().filter(|d| d.kind == kind) {
                let is_installed = self.dependency_is_installed(source, &dep.id);
                let label = dep.name.as_deref().unwrap_or(&dep.id).to_owned();
                let provider = if source == SourceId::Horizon && dep.name.is_some() {
                    let id = dep.id.clone();
                    ui::link(
                        SharedString::from(format!("mods-detail-dep-{id}")),
                        label,
                        &self.theme,
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(provider) = browser::horizon::known_project(&id) {
                            this.check_opened(&provider);
                            this.mods_open(provider);
                            cx.notify();
                        }
                    }))
                    .into_any_element()
                } else {
                    ui::text(13., FontWeight::NORMAL, 0.85)
                        .child(label)
                        .into_any_element()
                };
                let mut row = div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.))
                    .child(provider)
                    .children(dep.version_req.as_ref().map(|ver| {
                        ui::text(11., FontWeight::NORMAL, 0.55)
                            .font_family(theme::MONO)
                            .child(ver.clone())
                    }))
                    .child(pill(kind.label(), color));
                if is_installed {
                    let (status_label, status_color) = if kind == DependencyKind::Incompatible {
                        (tr("Installed (conflict)"), ui::danger())
                    } else {
                        (tr("Installed"), ui::live())
                    };
                    row = row.child(pill(status_label, status_color));
                }
                section = section.child(row);
            }
        }
        section
    }
}

/// The mockup's `Tabs` at size `sm`: 32 px, 13 px, white at 12 % on the open one.
/// A tab of the Mods page's small strips: a [`ui::pill_tab`] 32 tall at 13 px.
fn small_tab(id: SharedString, label: &'static str, open: bool, t: &theme::Theme) -> Stateful<Div> {
    ui::pill_tab(id, tr(label), open, 32., t)
        .flex_none()
        .gap(px(6.))
        .text_size(px(13.))
}

/// One project's kind, for a Modrinth result's second word (`Resource pack`).
fn kind_name(kind: PackKind) -> &'static str {
    match kind {
        PackKind::Mod => "Mod",
        PackKind::Modpack => "Modpack",
        PackKind::ResourcePack => "Resource pack",
        PackKind::Shader => "Shader pack",
        PackKind::DataPack => "Data pack",
    }
}
