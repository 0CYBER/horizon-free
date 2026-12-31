use super::*;

impl Launcher {
    // ----- The Create dialog ----------------------------------------------------------------

    pub(crate) fn create_dialog(&mut self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let t = self.theme;
        if t.glass {
            return self.glass_create_dialog(cx);
        }
        let c = self.servers.create.as_ref()?;
        let (new_world, copy, worlds) = (c.new_world, c.copy.clone(), c.worlds.clone());
        let (mode, difficulty, max_players) = (c.mode, c.difficulty, c.max_players);
        let (friends_only, eula, eula_missing) = (c.friends_only, c.eula, c.eula_missing);
        let creating = self.servers.creating;
        let row = |label: &'static str, control: AnyElement| {
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(caps(label).text_color(t.muted))
                .child(control)
        };
        let weak = cx.entity().downgrade();
        let pick = move |f: fn(&mut Create, &'static str)| {
            let weak = weak.clone();
            move |value: &'static str, _: &mut Window, cx: &mut App| {
                let _ = weak.update(cx, |this, cx| {
                    if let Some(c) = &mut this.servers.create {
                        f(c, value);
                    }
                    cx.notify();
                });
            }
        };
        let world_kind = segments(
            "create-world",
            &[("new", "New world"), ("copy", "Copy one of my worlds")],
            if new_world { "new" } else { "copy" },
            &t,
            pick(|c, v| c.new_world = v == "new"),
        );
        let world_detail = if new_world {
            self.field(
                Field::Seed,
                "Seed (optional: leave empty for a random world)",
                400.,
                cx,
            )
            .into_any_element()
        } else if worlds.is_empty() {
            text(theme::CAPTION)
                .text_color(t.muted)
                .child(tr(
                    "You have no single-player world yet: play one first, or choose New world.",
                ))
                .into_any_element()
        } else {
            let mut list = div().flex().flex_col().gap(px(2.));
            for (i, (name, path)) in worlds.into_iter().take(8).enumerate() {
                let chosen = copy.as_ref() == Some(&path);
                list = list.child(
                    div()
                        .id(SharedString::from(format!("create-copy-{i}")))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .h(px(32.))
                        .px(px(10.))
                        .rounded(px(theme::RADIUS))
                        .cursor_pointer()
                        .when(chosen, |d| d.bg(t.plate_soft))
                        .hover(move |s| s.bg(t.plate_soft))
                        .child(
                            div()
                                .size(px(12.))
                                .bg(if chosen { t.accent } else { t.well }),
                        )
                        .child(text(theme::UI).text_color(t.ink).child(name))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if let Some(c) = &mut this.servers.create {
                                c.copy = Some(path.clone());
                            }
                            cx.notify();
                        })),
                );
            }
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(list)
                .child(text(theme::CAPTION).text_color(t.muted).child(tr(
                    "The server gets a copy: your single-player world stays as it is.",
                )))
                .into_any_element()
        };
        let modes = segments("create-mode", &MODES, mode, &t, pick(|c, v| c.mode = v));
        let difficulties = segments(
            "create-difficulty",
            &DIFFICULTIES,
            difficulty,
            &t,
            pick(|c, v| c.difficulty = v),
        );
        let who = segments(
            "create-who",
            &[
                ("friends", "Friends only"),
                ("anyone", "Anyone with the address"),
            ],
            if friends_only { "friends" } else { "anyone" },
            &t,
            pick(|c, v| c.friends_only = v == "friends"),
        );
        let step = |id: &'static str, label: &'static str, delta: i32, cx: &mut Context<Self>| {
            button(id, label, Kind::Secondary, &t)
                .w(px(36.))
                .px(px(0.))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if let Some(c) = &mut this.servers.create {
                        c.max_players = (c.max_players as i32 + delta).clamp(1, 100) as u32;
                    }
                    cx.notify();
                }))
        };
        let players = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(step("create-fewer", "−", -1, cx))
            .child(
                text(theme::UI)
                    .w(px(44.))
                    .flex()
                    .justify_center()
                    .text_color(t.ink)
                    .child(max_players.to_string()),
            )
            .child(step("create-more", "+", 1, cx));
        let checkbox = |id: &'static str, on: bool| {
            div()
                .id(id)
                .flex_none()
                .size(px(18.))
                .bg(if on { t.accent } else { t.well })
                .flex()
                .items_center()
                .justify_center()
                .text_color(t.on_accent)
                .text_size(px(12.))
                .cursor_pointer()
                .when(on, |d| d.child("✓"))
        };
        let eula_line = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(checkbox("create-eula", eula).on_click(cx.listener(
                |this, _: &ClickEvent, _, cx| {
                    if let Some(c) = &mut this.servers.create {
                        c.eula = !c.eula;
                        c.eula_missing = false;
                    }
                    cx.notify();
                },
            )))
            .child(
                text(theme::UI)
                    .text_color(if eula_missing { t.danger } else { t.ink })
                    .child("I agree to the Minecraft EULA"),
            )
            .child(
                div()
                    .id("create-eula-read")
                    .text_size(px(theme::UI.px))
                    .text_color(t.accent)
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.8))
                    .child(tr("Read it"))
                    .on_click(|_, _, cx| cx.open_url(servers::EULA_URL)),
            );
        let body = div()
            .id("create-body")
            .flex()
            .flex_col()
            .min_h_0()
            .gap(px(20.))
            .px(px(28.))
            .pt(px(28.))
            .pb(px(20.))
            .overflow_y_scroll()
            .child(caps("New server").text_color(t.muted))
            .child(
                text(theme::HEADING)
                    .text_color(t.ink)
                    .child(tr("Create a server")),
            )
            .child(text(theme::CAPTION).text_color(t.muted).child(tr(
                "Everything has a default: accept Minecraft's terms and Create makes a friends-only survival \
                world. You can change all of it later, from the server's Settings tab.",
            )))
            .child(row(
                "Name",
                self.field(Field::Name, "My server", 400., cx)
                    .into_any_element(),
            ))
            .child(row(
                "World",
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(div().flex().child(world_kind))
                    .child(world_detail)
                    .into_any_element(),
            ))
            .child(row(
                "Game mode",
                div().flex().child(modes).into_any_element(),
            ))
            .child(row(
                "Difficulty",
                div().flex().child(difficulties).into_any_element(),
            ))
            .child(row("Most players at once", players.into_any_element()))
            .child(row(
                "Who can join",
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(div().flex().child(who))
                    .when(friends_only, |d| {
                        d.child(self.field(
                            Field::Players,
                            "Players allowed in, separated by commas (you first)",
                            480.,
                            cx,
                        ))
                        .child(text(theme::CAPTION).text_color(t.muted).child(
                            "The first one becomes an operator. Add more later on the Players tab.",
                        ))
                    })
                    .into_any_element(),
            ))
            .child(eula_line);
        let mut foot = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_end()
            .gap(px(12.))
            .px(px(28.))
            .pt(px(8.))
            .pb(px(28.));
        if creating {
            let last = self.servers.job_log.back().cloned().unwrap_or_default();
            foot = foot.child(
                text(theme::CAPTION)
                    .flex_1()
                    .min_w_0()
                    .text_color(t.muted)
                    .truncate()
                    .child(format!("Creating… {last}")),
            );
        } else if let Some(p) = &self.servers.problem {
            foot = foot.child(
                text(theme::CAPTION)
                    .flex_1()
                    .min_w_0()
                    .text_color(t.danger)
                    .child(p.message.clone()),
            );
            if let Some(fix @ Fix::Prepare(_)) = p.fix.clone() {
                foot = foot.child(
                    button("create-fix", "Prepare the game files", Kind::Secondary, &t).on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.fix(fix.clone(), cx);
                            cx.notify();
                        }),
                    ),
                );
            }
        } else if eula_missing {
            foot = foot.child(
                text(theme::CAPTION)
                    .flex_1()
                    .text_color(t.danger)
                    .child(tr("Tick the EULA box to create the server.")),
            );
        }
        let cancel = button("create-cancel", tr("Cancel"), Kind::Secondary, &t);
        let create = button("create-go", tr("Create"), Kind::Primary, &t);
        foot = if creating {
            foot.child(disabled(cancel)).child(disabled(create))
        } else {
            foot.child(cancel.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.servers.create = None;
                this.servers.problem = None;
                cx.notify();
            })))
            .child(if self.servers.busy.is_some() {
                disabled(create)
            } else {
                create.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.create_server();
                    cx.notify();
                }))
            })
        };
        let card = plate(&t)
            .flex()
            .flex_col()
            .w_full()
            .max_w(px(640.))
            .max_h_full()
            .bg(t.page)
            .child(self.servers.create_scroll.wrap(body, &t))
            .child(foot);
        Some(crate::a11y::dialog(
            "create-dialog",
            div()
                .id("create-dialog")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .px(px(32.))
                .py(px(24.))
                .bg(t.page.opacity(0.92))
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .occlude()
                .child(card),
            tr("Create a server"),
        ))
    }
}
