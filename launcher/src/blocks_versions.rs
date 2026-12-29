//! Quick play, joining a friend, and the blocky look's Versions page.
use super::*;

/// Installed releases that need their own row once the catalog request settles.
/// Native and imported builds already have dedicated sections.
fn unlisted_version(releases: &Load<Vec<Release>>, tag: &str) -> bool {
    if native_mods::is_native(tag) || build_import::is_imported(tag) {
        return false;
    }
    match releases {
        Load::Loading => false,
        Load::Ready(list) => !list.iter().any(|r| r.tag == tag),
        Load::Failed(_) => true,
    }
}

impl Launcher {
    /// Join a friend: a code field and Join, which starts the game straight
    /// into the friend's world (errors show in the game).
    /// Plays the selected instance straight into a world (`--world`) or a server (`--server`):
    /// flags every Horizon release takes.
    pub(crate) fn quick_play(&mut self, flag: &'static str, value: String) {
        self.quick_play = Some((flag, value));
        self.play();
        if self.starting_client.is_none() {
            self.quick_play = None;
        }
    }

    pub(crate) fn join_friend(&mut self) {
        if horizon_friends::invite::parse(self.friend_code.text()).is_none() {
            return;
        }
        self.joining = Some(self.friend_code.text().to_string());
        self.play();
        if self.starting_client.is_none() {
            self.joining = None;
        }
    }

    /// Use and Remove for an installed version; Remove asks once more before it deletes.
    pub(crate) fn version_actions(&self, tag: &str, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let confirming = self.confirm_remove.as_deref() == Some(tag);
        let (t1, t2) = (tag.to_string(), tag.to_string());
        div()
            .flex()
            .items_center()
            .gap(px(4.))
            .children(
                self.use_version_action(tag)
                    .filter(|_| !confirming)
                    .map(|(id, tip)| {
                        button(format!("use-{tag}"), "Use", Kind::Ghost, &t)
                            .tooltip(crate::glass_ui::tip(tip))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                if let Err(e) = this.use_version_for(&id, &t1) {
                                    this.record_install_error(t1.clone(), e);
                                }
                                cx.notify();
                            }))
                    }),
            )
            .child(
                button(
                    format!("remove-{tag}"),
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
                    if this.confirm_remove.as_ref() == Some(&t2) {
                        this.remove(&t2);
                    } else {
                        this.confirm_remove = Some(t2.clone());
                    }
                    cx.notify();
                })),
            )
    }

    /// An installed build outside the release list, with its source and Use and Remove.
    pub(crate) fn local_build_row(
        &self,
        tag: &str,
        on_disk: &dyn Fn(&String) -> Option<u64>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let selected = self.selected().map(String::as_str) == Some(tag);
        let mut meta = Vec::new();
        if let Some(about) = native_mods::about(tag) {
            meta.push(trf("Built on {base}", &[("base", &about.base)]));
        }
        if let Some(about) = build_import::about(tag) {
            let base = horizon_launcher::nightly::label(&about.base).unwrap_or(about.base);
            meta.push(trf("Game files from {base}", &[("base", &base)]));
            meta.push(about.file);
        }
        if let Some(n) = on_disk(&tag.to_string()) {
            meta.push(trf("{size} on disk", &[("size", &megabytes(n))]));
        }
        let right = if self.removing.iter().any(|r| r == tag) {
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .w(px(180.))
                .child(progress_bar(None, &t))
                .child(
                    text(theme::MICRO)
                        .text_color(t.muted)
                        .child(tr("Removing…")),
                )
        } else {
            self.version_actions(tag, cx)
        };
        let error = self
            .install_error
            .as_ref()
            .filter(|(e, _)| e == tag)
            .map(|(_, e)| e.clone());
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .py(px(14.))
            .px(px(16.))
            .bg(t.panel)
            .children(blocks::edges(t.bevel, t.lip, theme::BEVEL))
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(4.))
                            .child(version_tag(tag).text_color(t.ink))
                            .child(caps(meta.join("  ·  ")).text_color(t.muted)),
                    )
                    .children(selected.then(|| caps(tr("In use")).text_color(t.accent)))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .w(px(190.))
                            .flex_none()
                            .child(right),
                    ),
            )
            .children(error.map(|e| notice(e, &t)))
    }

    /// Both looks keep the same installed builds available to switch to, even offline.
    pub(super) fn local_build_sections(
        &self,
        on_disk: &dyn Fn(&String) -> Option<u64>,
        cx: &mut Context<Self>,
    ) -> impl Iterator<Item = Div> {
        let mut section = |title: &str, is: &dyn Fn(&str) -> bool, note: Option<&str>| {
            if self.theme.glass {
                self.glass_local_builds(title, is, note, on_disk, cx)
            } else {
                self.local_builds(title, is, note, on_disk, cx)
            }
        };
        [
            section(tr("Native mod builds"), &native_mods::is_native, None),
            section(
                tr("Imported builds"),
                &build_import::is_imported,
                Some(tr(
                    "Unsigned: you picked these programs yourself, and Horizon can't \
                    check where they came from. Updates never replace them.",
                )),
            ),
            section(
                tr("On this computer"),
                &|tag| unlisted_version(&self.releases, tag),
                Some(tr(
                    "Not in Horizon's version list right now. You can still play or remove them.",
                )),
            ),
        ]
        .into_iter()
        .flatten()
    }

    /// The installed builds of one kind under their caption, with an optional notice.
    fn local_builds(
        &self,
        title: &str,
        is: &dyn Fn(&str) -> bool,
        notice_: Option<&str>,
        on_disk: &dyn Fn(&String) -> Option<u64>,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let t = self.theme;
        let tags: Vec<&String> = self
            .installed
            .iter()
            .chain(&self.removing)
            .filter(|v| is(v))
            .collect();
        (!tags.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(caps(title).text_color(t.muted))
                .children(notice_.map(|n| notice(n.to_string(), &t)))
                .children(
                    tags.into_iter()
                        .map(|tag| self.local_build_row(tag, on_disk, cx)),
                )
        })
    }

    pub(crate) fn versions_page(&mut self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let header = page_header(
            "Versions",
            "Builds from GitHub. Each one installs into its own folder.",
            &t,
        );
        // Measured again when the installed versions change.
        if let Some(tags) = self.disk.request(&self.installed) {
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                let (disk, total) = backend::disk_use(&tags);
                let _ = tx.send(Msg::DiskUse(tags, disk, total));
            });
        }
        let on_disk = |tag: &String| self.disk.size(tag);
        let used = self.disk.total;
        if t.glass {
            return self.glass_versions(&on_disk, used, cx);
        }
        // The list's own action at the end of the line above it: a build the player has.
        let import: AnyElement = if self.importing_build {
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .w(px(180.))
                .child(progress_bar(None, &t))
                .child(
                    text(theme::MICRO)
                        .text_color(t.muted)
                        .child(tr("Importing…")),
                )
                .into_any_element()
        } else {
            button("import-build", "Import a game build…", Kind::Secondary, &t)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.import_build(cx)))
                .into_any_element()
        };
        let page = div()
            .flex()
            .flex_col()
            .gap(px(32.))
            .child(header)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.))
                    .child(text(theme::UI).text_color(t.muted).when(used > 0, |d| {
                        d.child(trf(
                            "Installed versions use {size}.",
                            &[("size", &megabytes(used))],
                        ))
                    }))
                    .child(import),
            )
            .children(self.import_error.clone().map(|e| notice(e, &t)));
        let page = page.children(self.local_build_sections(&on_disk, cx));
        let releases = match &self.releases {
            Load::Loading => return page.child(centered(tr("Loading releases…"), &t)),
            Load::Failed(e) => {
                return page.child(
                    centered(&trf("Couldn't load releases. {error}", &[("error", e)]), &t).child(
                        button("retry", "Try again", Kind::Secondary, &t).on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| {
                                this.fetch_releases();
                                cx.notify();
                            },
                        )),
                    ),
                );
            }
            Load::Ready(r) if r.is_empty() => {
                return page.child(centered(tr("No releases yet."), &t));
            }
            Load::Ready(r) => r,
        };
        // A hundred releases: only the rows near the screen are drawn.
        enum BlocksRow {
            Build {
                index: usize,
                outdated: bool,
            },
            Group {
                minecraft: String,
                builds: Vec<usize>,
                outdated: bool,
            },
            Others,
        }
        let (rows, hidden_earlier): (Vec<BlocksRow>, bool) =
            match horizon_launcher::version_groups::groups(releases) {
                Some(groups) => {
                    let (groups, hidden) = horizon_launcher::version_groups::filter_for_versions(
                        groups,
                        self.settings.show_outdated_versions,
                        |i| self.keep_version_row(&releases[i].tag),
                    );
                    let mut rows = vec![BlocksRow::Group {
                        minecraft: groups.current.minecraft,
                        builds: groups.current.builds,
                        outdated: false,
                    }];
                    rows.extend(groups.earlier.into_iter().map(|group| BlocksRow::Group {
                        minecraft: group.minecraft,
                        builds: group.builds,
                        outdated: true,
                    }));
                    if !groups.unknown.is_empty() {
                        rows.push(BlocksRow::Others);
                        rows.extend(groups.unknown.into_iter().map(|index| BlocksRow::Build {
                            index,
                            outdated: true,
                        }));
                    }
                    (rows, hidden)
                }
                None => (
                    (0..releases.len())
                        .map(|index| BlocksRow::Build {
                            index,
                            outdated: false,
                        })
                        .collect(),
                    false,
                ),
            };
        let keep = |row: usize| {
            let check = |i: usize| {
                let tag = &releases[i].tag;
                self.installing.as_ref().is_some_and(|(t, _)| t == tag)
                    || self.install_error.as_ref().is_some_and(|(t, _)| t == tag)
                    || self.confirm_remove.as_ref() == Some(tag)
                    || self.removing.contains(tag)
            };
            match &rows[row] {
                BlocksRow::Build { index, .. } => check(*index),
                BlocksRow::Group { builds, .. } => builds.iter().copied().any(check),
                BlocksRow::Others => false,
            }
        };
        let list = self.long_list.clone().column(
            &self.content_scroll.handle,
            rows.len(),
            10.,
            keep,
            |row| match &rows[row] {
                BlocksRow::Build { index, outdated } => self
                    .blocks_release_row(&releases[*index], *outdated, false, &on_disk, cx)
                    .into_any_element(),
                BlocksRow::Group {
                    minecraft,
                    builds,
                    outdated,
                } => {
                    let has_error = builds.iter().any(|&i| {
                        self.install_error
                            .as_ref()
                            .is_some_and(|(t, _)| t == &releases[i].tag)
                    });
                    let open = self
                        .versions_open
                        .get(minecraft)
                        .copied()
                        .unwrap_or(!*outdated || has_error);
                    let newest = &releases[builds[0]];
                    let any_installed = builds
                        .iter()
                        .any(|&i| self.installed.contains(&releases[i].tag));
                    let any_in_use = builds.iter().any(|&i| {
                        self.selected().map(String::as_str) == Some(releases[i].tag.as_str())
                    });
                    let subtitle = format!(
                        "{} · {}",
                        trf(
                            "Last updated {date}",
                            &[("date", &glass_versions::published(&newest.date, ""))],
                        ),
                        glass_versions::build_count_label(builds.len()),
                    );
                    let status_badge = if *outdated {
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(6.))
                            .px(px(8.))
                            .py(px(3.))
                            .bg(t.danger.opacity(0.18))
                            .border_1()
                            .border_color(t.danger)
                            .child(blocks::icon("info-box", 14., t.danger))
                            .child(
                                caps(tr("Outdated · Unsupported"))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(t.danger),
                            )
                    } else {
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .px(px(8.))
                            .py(px(3.))
                            .bg(t.success.opacity(0.16))
                            .border_1()
                            .border_color(t.success)
                            .child(
                                caps(tr("Current · Supported"))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.success),
                            )
                    };
                    let version = minecraft.clone();
                    let head = keyboard(
                        div()
                            .id(SharedString::from(format!("blocks-minecraft-{minecraft}")))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(16.))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.versions_open.insert(version.clone(), !open);
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .min_w_0()
                                    .gap(px(4.))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_wrap()
                                            .items_center()
                                            .gap(px(10.))
                                            .child(text(theme::HEADING).text_color(t.ink).child(
                                                trf(
                                                    "Minecraft {version}",
                                                    &[("version", minecraft)],
                                                ),
                                            ))
                                            .child(status_badge)
                                            .when(any_in_use, |d| {
                                                d.child(caps(tr("In use")).text_color(t.accent))
                                            })
                                            .when(any_installed && !any_in_use, |d| {
                                                d.child(
                                                    caps(tr("Installed")).text_color(t.ink_soft),
                                                )
                                            }),
                                    )
                                    .child(
                                        crate::glass_ui::tabular(
                                            text(theme::UI).text_color(t.muted),
                                        )
                                        .child(subtitle),
                                    ),
                            )
                            .child(
                                blocks::icon("chevron-down", 18., t.muted).with_transformation(
                                    gpui::Transformation::rotate(gpui::radians(if open {
                                        std::f32::consts::PI
                                    } else {
                                        0.
                                    })),
                                ),
                            ),
                        &t,
                    );
                    let banner = (*outdated && open).then(|| {
                        div()
                            .flex()
                            .items_start()
                            .gap(px(10.))
                            .p(px(12.))
                            .bg(t.danger.opacity(0.14))
                            .border_2()
                            .border_color(t.danger)
                            .child(blocks::icon("info-box", 16., t.danger).mt(px(2.)))
                            .child(
                                text(theme::UI)
                                    .flex_1()
                                    .min_w_0()
                                    .text_color(t.danger)
                                    .child(glass_versions::outdated_warning_text(minecraft)),
                            )
                    });
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .p(px(18.))
                        .bg(t.panel)
                        .when(*outdated, |d| d.border_2().border_color(t.danger))
                        .children(blocks::edges(t.bevel, t.lip, theme::BEVEL))
                        .child(head)
                        .children(banner)
                        .when(open, |d| {
                            d.child(div().flex().flex_col().gap(px(8.)).children(
                                builds.iter().map(|&i| {
                                    self.blocks_release_row(
                                        &releases[i],
                                        *outdated,
                                        true,
                                        &on_disk,
                                        cx,
                                    )
                                }),
                            ))
                        })
                        .into_any_element()
                }
                BlocksRow::Others => div()
                    .mt(px(12.))
                    .child(caps(tr("Other builds")).text_color(t.muted))
                    .into_any_element(),
            },
        );
        page.child(list).when(hidden_earlier, |d| {
            d.child(
                div().flex().justify_center().pt(px(12.)).child(keyboard(
                    div()
                        .id("blocks-versions-outdated-hint")
                        .px(px(8.))
                        .py(px(4.))
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.open_settings_updates(window, cx);
                        }))
                        .child(text(theme::CAPTION).text_color(t.muted).child(tr(
                            "Older Minecraft versions are hidden by default (Settings).",
                        ))),
                    &t,
                )),
            )
        })
    }

    /// One release's row on the blocky Versions page; marks `Outdated` when it belongs to an
    /// earlier Minecraft version group. When `grouped` is true, omits the redundant Minecraft
    /// version chip because the enclosing group card already names it.
    fn blocks_release_row(
        &self,
        release: &Release,
        outdated: bool,
        grouped: bool,
        on_disk: &dyn Fn(&String) -> Option<u64>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let release = release.clone();
        let notes = self.notes_section(&release, cx);
        let tag = release.tag.clone();
        let installed = self.installed.contains(&tag);
        let selected = self.selected() == Some(&tag);
        let mut meta = vec![release.date.clone()];
        // The Minecraft version it plays, when shown outside a Minecraft version group (#23669).
        if !grouped {
            if let Some(version) = release
                .minecraft
                .as_deref()
                .and_then(horizon_launcher::version_groups::name)
            {
                meta.push(trf("Minecraft {version}", &[("version", version)]));
            }
        }
        if let Some((_, size)) = release.asset {
            meta.push(megabytes(size));
        }
        if let Some(n) = on_disk(&tag) {
            meta.push(trf("{size} on disk", &[("size", &megabytes(n))]));
        }
        let summary = blocks_release_summary(&release);
        let right: gpui::AnyElement =
            if let Some((_, p)) = self.installing.as_ref().filter(|(t, _)| *t == tag) {
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .w(px(180.))
                    .child(progress_bar(Some(self.bar), &t))
                    .child(
                        crate::glass_ui::tabular(text(theme::MICRO))
                            .w(px(36.))
                            .text_color(t.muted)
                            .child(format!("{:.0}%", p * 100.)),
                    )
                    .into_any_element()
            } else if self.removing.contains(&tag) {
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .w(px(180.))
                    .child(progress_bar(None, &t))
                    .child(
                        text(theme::MICRO)
                            .text_color(t.muted)
                            .child(tr("Removing…")),
                    )
                    .into_any_element()
            } else if installed && backend::needs_game_architecture_install(&tag, &release) {
                let mut b = button(
                    format!("install-selected-architecture-{tag}"),
                    tr("Install selected build"),
                    Kind::Secondary,
                    &t,
                );
                if self.installing.is_some() {
                    b = disabled(b);
                } else {
                    b = b.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.install(&release);
                        cx.notify();
                    }));
                }
                b.into_any_element()
            } else if installed {
                self.version_actions(&tag, cx).into_any_element()
            } else if release.asset.is_none() {
                let (line, download) = horizon_launcher::refusals::no_build_card(release.withdrawn);
                let line = text(theme::CAPTION).text_color(t.muted).child(line);
                match download {
                    Some(url) => line
                        .id(SharedString::from(format!("no-build-{tag}")))
                        .cursor_pointer()
                        .on_click(move |_: &ClickEvent, _, cx| cx.open_url(&url))
                        .into_any_element(),
                    None => line.into_any_element(),
                }
            } else {
                let mut b = button(format!("install-{tag}"), "Install", Kind::Secondary, &t);
                if self.installing.is_some() {
                    b = disabled(b);
                } else {
                    b = b.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.install(&release);
                        cx.notify();
                    }));
                }
                b.into_any_element()
            };
        let status = if selected {
            Some(caps(tr("In use")).text_color(t.accent))
        } else if installed {
            Some(caps(tr("Installed")).text_color(t.ink_soft))
        } else {
            None
        };
        let error = self
            .install_error
            .as_ref()
            .filter(|(t, _)| *t == tag)
            .map(|(_, e)| e.clone());
        let summary_el = summary.map(|s| text(theme::UI).text_color(t.muted).truncate().child(s));
        let id = SharedString::from(format!("release-{tag}"));
        let row = div()
            .id(id.clone())
            .relative()
            .flex()
            .flex_col()
            .gap(px(10.))
            .py(px(14.))
            .px(px(16.))
            .bg(t.panel)
            .when(outdated, |d| d.border_2().border_color(t.danger))
            .children(blocks::edges(t.bevel, t.lip, theme::BEVEL))
            .child(hover_layer(&id, t.raised, 0., 0.))
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(4.))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(version_tag(&tag).text_color(t.ink))
                                    .when(outdated, |d| {
                                        d.child(
                                            div()
                                                .px(px(6.))
                                                .py(px(2.))
                                                .bg(t.danger.opacity(0.18))
                                                .border_1()
                                                .border_color(t.danger)
                                                .child(
                                                    caps(tr("Outdated"))
                                                        .font_weight(FontWeight::BOLD)
                                                        .text_color(t.danger),
                                                ),
                                        )
                                    }),
                            )
                            .children(summary_el),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_end()
                            .gap(px(2.))
                            .flex_none()
                            .children(status)
                            .child(caps(meta.join("  ·  ")).text_color(t.muted)),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .w(px(190.))
                            .flex_none()
                            .child(right),
                    ),
            )
            .children(error.map(|e| notice(e, &t)))
            .child(notes);
        track_hover(row, id)
    }
}

/// Optional subtitle for a Blocky release row. Omits standard Nightly titles (`Nightly YYYY-MM-DD
/// · <commit>`) because `version_tag` already shows `Nightly · <commit>` and the metadata line
/// shows the date; keeps custom `: <summary>` notes and distinct non-nightly titles.
fn blocks_release_summary(release: &Release) -> Option<String> {
    if let Some((_, rest)) = release.name.split_once(": ") {
        let rest = rest.trim();
        return (!rest.is_empty()).then(|| rest.to_owned());
    }
    let trimmed = release.name.trim();
    if trimmed.is_empty() {
        return None;
    }
    if release.nightly.is_some()
        && horizon_launcher::nightly::label(&release.tag).is_some()
        && trimmed.starts_with("Nightly")
    {
        return None;
    }
    (trimmed != release.tag && trimmed != release.tag.trim_start_matches('v'))
        .then(|| trimmed.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str, name: &str, nightly: bool) -> Release {
        Release {
            tag: tag.into(),
            name: name.into(),
            body: String::new(),
            date: "2026-12-15".into(),
            time: String::new(),
            asset: None,
            withdrawn: false,
            prerelease: false,
            nightly: nightly.then(|| "nightly".into()),
            minecraft: Some("26.4".into()),
        }
    }

    #[test]
    fn installed_releases_stay_selectable_when_missing_from_the_catalog() {
        let installed = [
            "v0.2.0",
            "v0.1.0",
            "native-test",
            "imported-2026-12-15-abcdef0",
        ];
        let unlisted = |releases| {
            installed
                .into_iter()
                .filter(|tag| unlisted_version(&releases, tag))
                .collect::<Vec<_>>()
        };
        assert!(unlisted(Load::Loading).is_empty());
        assert_eq!(
            unlisted(Load::Failed("offline".into())),
            ["v0.2.0", "v0.1.0"]
        );
        assert_eq!(unlisted(Load::Ready(vec![])), ["v0.2.0", "v0.1.0"]);
        assert_eq!(
            unlisted(Load::Ready(vec![release("v0.2.0", "v0.2.0", false)])),
            ["v0.1.0"]
        );
    }

    #[test]
    fn blocks_release_summary_drops_duplicate_nightly_title_and_keeps_custom_notes() {
        assert_eq!(
            blocks_release_summary(&release(
                "nightly-2026-12-15-a1b2c3d",
                "Nightly 2026-12-15 · a1b2c3d",
                true,
            )),
            None
        );
        assert_eq!(
            blocks_release_summary(&release(
                "nightly-2026-12-15-a1b2c3d",
                "Nightly 2026-12-15 · a1b2c3d: Crash fix",
                true,
            )),
            Some("Crash fix".into())
        );
        assert_eq!(
            blocks_release_summary(&release("v0.2.0", "v0.2.0: Winter update", false)),
            Some("Winter update".into())
        );
        assert_eq!(
            blocks_release_summary(&release("v0.2.0", "v0.2.0", false)),
            None
        );
    }
}
