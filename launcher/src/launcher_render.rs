//! The launcher's frame (`Render for Launcher`) and its opening.
use super::*;

impl Render for Launcher {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        if specimen::wanted() {
            return div()
                .flex()
                .flex_col()
                .size_full()
                .bg(t.side)
                .children(titlebar::render(&t, window))
                .child(specimen::render(&t));
        }
        motion::begin_frame();
        if std::mem::take(&mut self.restyle) {
            self.theme = self.settings_theme(window);
        }
        glass_ui::set_on(self.theme.glass);
        glass_ui::set_light(!self.theme.dark);
        glass::set_light(!self.theme.dark);
        self.look = self.theme.look;
        glass_ui::set_look(self.look);
        glass_ui::set_effects(self.settings.effects);
        glass::set_look(self.look);
        // The mockup tints the scene with any accent but its violet.
        let tint = (self.theme.dark && self.look.accent != horizon_theme::glass::ACCENT)
            .then(|| horizon_theme::glass::mix_oklab(self.look.accent, 0x767676, 0.58));
        let blur = self.look.blur;
        let performance = self.settings.performance();
        // Performance mode's plates are solid: no glass, no blur, nothing sampled from the scene.
        // So are an OLED theme's, over its own black sky.
        let sunset = self.theme.glass && self.theme.dark && self.theme.scene;
        glass::set_plain(
            performance || (self.theme.dark && !self.theme.scene),
            self.theme.edge,
        );
        // A frame per wheel notch's step is what Performance mode saves: notches jump there.
        glide::set_on(!performance);
        // Reduced motion (the player's or the system's) holds GPUI's own animations too.
        sky::set_preference(self.settings.reduce_motion);
        cx.set_reduce_motion(motion::still());
        let blur = if performance { 0. } else { blur };
        // Hypr Neon's night rains, except in performance mode.
        let rains = self.theme.dark && self.theme.edge.is_some() && !performance;
        let accent = self.look.accent;
        self.scale = window.scale_factor();
        self.perf.frame();
        if self.bench.as_ref().is_some_and(perf::Bench::scrolling) {
            self.bench_scroll(window);
        }
        self.servers.note_focus(window, cx);
        self.friend_focused = self.friend_focus.is_focused(window);
        self.mods.note_focus(window);
        self.github.note_focus(window);
        self.args_focused = self.args_focus.is_focused(window);
        self.proxy_focused = self.proxy_focus.is_focused(window);
        self.cert_focused = self.cert_focus.is_focused(window);
        self.settings_query_focused = self.settings_query_focus.is_focused(window);
        let size = window.viewport_size();
        self.window_width = f32::from(size.width);
        self.window_long_side = f32::from(size.width).max(f32::from(size.height));
        self.scale_factor = window.scale_factor();
        let shown = if t.glass && self.page == Page::Settings {
            self.behind
        } else {
            self.page
        };
        let content = match shown {
            Page::Play => self.play_page(cx),
            Page::Versions => self.versions_page(cx),
            Page::Mods => self.mods_page(cx),
            Page::Servers => self.servers_page(cx),
            Page::Wardrobe => self.wardrobe_page(cx),
            Page::Shop => self.shop_page(cx),
            Page::Settings => self.settings_page(cx),
        };
        // The new page fades in and rises a few pixels, as the website's tabs do (`hzl-pop`).
        let content = div()
            .relative()
            .w_full()
            // Let the page shrink inside the padded flex row so long notices can wrap.
            .min_w_0()
            .child(content)
            // Marks frames that actually paint content (including non-glass themes) so retired
            // atlas images are only freed after a real paint, not a cached-layer replay (#23953).
            .child(glass::content_paint_ack())
            .with_animation(
                ElementId::named_usize("page", self.switches),
                motion::eased(motion::PAGE),
                |d, p| d.opacity(p).top(px(motion::PAGE_RISE * (1. - p))),
            );
        if window.focused(cx).is_none() {
            window.focus(&self.root_focus, cx);
        }
        // The glass look draws the new design's scene in the dark appearance; the light look and
        // the blocky looks keep the baked sky. The sky is tiles that don't depend on the
        // window's size, so a resize costs no rebake.
        // A scroll-only frame never paints the page: GPUI Fast just replays its cached scroll
        // layer, whose paint operations can still reference the atlas tiles of images retired
        // then (#23953). Free those images only once a frame has painted content again.
        if glass::begin_build(window) {
            self.pictures.free_retired(window);
            self.wardrobe_marks.free_replaced(window);
            self.shop.free_replaced(window);
        }
        let painted = (!sunset).then(|| {
            let (night, size) = (t.night, (size.width.into(), size.height.into()));
            // A new blur, size or theme is blurred on a worker; the plates keep the last one
            // until it is ready, so dragging Blur never holds a frame.
            if let Some(job) = sky::frost_later(&night, size) {
                cx.spawn(async move |this, cx| {
                    let done = cx.background_spawn(async move { job() }).await;
                    glass::frost_done(done);
                    let _ = this.update(cx, |_, cx| cx.notify());
                })
                .detach();
            }
            (night, size, window.scale_factor())
        });
        // What is behind the launcher, handed to its views only when it changed: reading them
        // on every frame would make each sky frame draw the launcher again too.
        let keep = frame::keep_clear(
            size.width.into(),
            size.height.into(),
            self.page == Page::Play,
        );
        let pushed = Pushed {
            keep,
            performance,
            tint,
            blur,
            rains,
            accent,
            painted,
            back: window_root::Back {
                side: t.side,
                sunset,
                rains,
                // The sunset is Home's scenery; elsewhere it is dimmed behind the work.
                dim: sunset && self.page != Page::Play,
            },
        };
        if self.pushed != Some(pushed) {
            self.pushed = Some(pushed);
            self.scene.update(cx, |scene, cx| {
                scene.set_performance(performance, cx);
                scene.set_look(tint, blur, cx);
            });
            self.rain
                .update(cx, |rain, cx| rain.set(rains, accent, keep, cx));
            if let Some((night, size, scale)) = painted {
                self.sky
                    .update(cx, |sky, cx| sky.set(night, size, scale, keep, cx));
            }
            self.backdrop.update(cx, |b, cx| b.set(pushed.back, cx));
        }
        // Dark: the glass frame over the scene, grounded on one pane; Light keeps the night one
        // over the dawn.
        let (topbar, sidebar) = if t.glass {
            (
                self.glass_topbar(window, cx),
                self.glass_rail(window, cx).into_any_element(),
            )
        } else {
            (self.topbar(cx), self.sidebar(window, cx).into_any_element())
        };
        let row_menu = if t.glass {
            self.row_menu(window, cx)
        } else {
            None
        };
        // Past the page's top or end it is pulled a little further, then springs back.
        let pull = self.rubber.shown(window);
        let page = self
            .content_scroll
            .wrap_watching(
                div()
                    .id("content")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        div()
                            .relative()
                            .top(px(pull))
                            .flex()
                            .w_full()
                            .min_w_0()
                            .px(px(theme::PAGE_GUTTER))
                            // The glass look's page heads hold their
                            // own 40 px above the title.
                            .pt(px(if self.page == Page::Play || t.glass {
                                0.
                            } else {
                                28.
                            }))
                            .pb(px(48.))
                            .child(content),
                    ),
                &t,
                // A scrolled page is drawn from its layer, not
                // rendered: the Mods page's card asks, once the
                // offset has moved, whether it must follow. This hears
                // the steps that move the page too, so a flick that
                // crosses the edge bounces.
                cx.listener(|this, ev: &gpui::ScrollEvent, window, cx| {
                    let handle = &this.content_scroll.handle;
                    let dy = f32::from(ev.delta.pixel_delta(px(20.)).y);
                    // Where the step found the page, before it moved it.
                    let (offset, max) = (
                        this.content_scroll.wheel_before(),
                        f32::from(handle.max_offset().y),
                    );
                    let precise = matches!(ev.delta, gpui::ScrollDelta::Pixels(_));
                    let redraw = this.rubber.scroll(dy, ev.touch_phase, precise, offset, max);
                    // A drag back that went to giving back the pull: the page, which gpui
                    // already moved by the whole step, keeps only what was left of it.
                    let held = this.rubber.take_held();
                    if held != 0. {
                        let x = handle.offset().x;
                        let y = (offset + dy - held).clamp(-max.max(0.), 0.);
                        handle.set_offset(gpui::point(x, px(y)));
                    }
                    if redraw || held != 0. {
                        // Asked for on the next frame: a notify sent while this event
                        // scrolled the page counts as part of that scroll and draws from
                        // the page's layer, so a flick meeting the edge would not bounce.
                        cx.on_next_frame(window, |_, _, cx| cx.notify());
                    }
                    if this.page != Page::Mods {
                        return;
                    }
                    cx.on_next_frame(window, |this, _, cx| {
                        if this.mods_sticky.moved(&this.content_scroll.handle) {
                            cx.notify();
                        }
                    });
                }),
            )
            .flex_1()
            .min_h_0()
            .when(t.glass, |d| d.mt(px(crate::glass::CONTENT_INSET)))
            .child(self.rubber_lift(cx));
        let mut root = div()
            .id("root")
            .track_focus(&self.root_focus)
            .on_action(cx.listener(|this, _: &crate::OpenSettings, window, cx| {
                this.open_settings_shortcut(window, cx);
            }))
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                if ev.keystroke.key == "escape" && this.pending_build_import.is_some() {
                    this.cancel_build_import();
                    cx.stop_propagation();
                    cx.notify();
                } else if ev.keystroke.key == "escape" && this.pending_consent.is_some() {
                    this.cancel_native_consent();
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                let k = &ev.keystroke;
                match k.key.as_str() {
                    "tab" => {
                        KEYBOARD.store(true, Ordering::Relaxed);
                        crate::pad_nav::tab(k.modifiers.shift, window, cx);
                    }
                    "escape" if this.welcome_escape() => {}
                    "escape" if this.consent_escape() => {}
                    "escape" if this.native_log_escape() => {}
                    "escape" if this.servers_escape() => {}
                    "escape" if this.instance_escape() => {}
                    "escape" if this.settings_escape() => {}
                    "escape" if this.screenshot_escape() => {}
                    "left" if this.screenshot_step(false) => {}
                    "right" if this.screenshot_step(true) => {}
                    _ => return,
                }
                cx.stop_propagation();
                cx.notify();
            }))
            // ⌘K (Ctrl+K elsewhere) wherever the focus is, even in a field: the palette.
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                let k = &ev.keystroke;
                let command = if cfg!(target_os = "macos") {
                    k.modifiers.platform
                } else {
                    k.modifiers.control
                        && !line_edit::altgr_text(
                            &k.modifiers,
                            k.key_char.as_deref(),
                            line_edit::ALTGR_IS_CTRL_ALT,
                        )
                };
                if this.theme.glass && command && !k.modifiers.shift && k.key == "k" {
                    this.palette_toggle(window, cx);
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .capture_any_mouse_down(|_, _, _| {
                KEYBOARD.store(false, Ordering::Relaxed);
                crate::pad_nav::cancel_pointer_follow();
            })
            .on_mouse_move(cx.listener(|this, ev: &gpui::MouseMoveEvent, window, cx| {
                let size = window.viewport_size();
                this.scene
                    .update(cx, |scene, cx| scene.point(ev.position, size, cx));
                this.rain.update(cx, |rain, cx| rain.poke(cx));
            }))
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .font_family(theme::FONT)
            .text_color(t.ink)
            .overflow_hidden()
            // First, so it takes a wheel notch before any scroll area does.
            .child(glide::wheel())
            .child(if t.glass {
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .size_full()
                    // The bar and the rail are one solid frame along the window's top and left;
                    // the page lies on the scene inside it, its corner rounded into the frame.
                    .child(topbar)
                    // The page keeps the collapsed rail's room; the rail opens over it, so the
                    // page never moves or squeezes when the pointer reaches for an instance.
                    .child(
                        div()
                            .relative()
                            .flex()
                            .flex_1()
                            .min_h_0()
                            .child(div().flex_none().w(px(frame::RAIL)))
                            .child(div().flex().flex_col().flex_1().min_w_0().child(page))
                            // The page's corner rounds into the frame; the opening rail covers it.
                            .child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .left(px(frame::RAIL))
                                    .child(crate::glass::fillet()),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .bottom_0()
                                    .left_0()
                                    .flex()
                                    .child(sidebar),
                            ),
                    )
            } else {
                div().relative().flex().size_full().child(sidebar).child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .child(topbar)
                        .child(page),
                )
            });
        root = root.children(row_menu);
        if self.page == Page::Servers {
            if let Some(dialog) = self.create_dialog(cx) {
                root = root.child(dialog);
            }
        }
        root = self.import_drop_target(root, cx);
        root = root.children(self.import_note(cx));
        if let Some(dialog) = self.instance_dialog(cx) {
            root = root.child(dialog);
        }
        if t.glass {
            // Settings eases in over the page it opened from, and back out as it closes.
            let open = self.page == Page::Settings;
            let p = motion::toward("settings-dialog", open, motion::PAGE);
            if open || p > 0. {
                root = root.child(self.settings_dialog(p, !open, cx));
            }
        }
        if let Some(panel) = self.native_log_panel(cx) {
            root = root.child(panel);
        }
        if self.page == Page::Play {
            if let Some(viewer) = self.screenshot_viewer(cx) {
                root = root.child(viewer);
            }
        }
        if let Some(palette) = self.palette_overlay(window, cx) {
            root = root.child(palette);
        }
        if self.pending_consent.is_some() {
            root = root.child(self.native_consent(cx));
        }
        if self.welcoming() {
            root = root.child(self.welcome_screen(cx));
        } else if self.asking_consent() {
            root = root.child(self.consent_screen(cx));
        }
        if self.asking_owner() {
            root = root.child(self.owner_screen(cx));
        }
        root = root.children(self.held_dialog(window, cx));
        root = root.children(self.build_import_consent(window, cx));
        root = root.children(self.toast_float());
        let launcher = div()
            .flex()
            .flex_col()
            .relative()
            .size_full()
            .children(titlebar::render(&t, window))
            .children(self.settings_save_notice(cx))
            .child(root.flex_1().min_h_0())
            .children(titlebar::resize_handles(window));
        // Last, once everything this frame draws has asked for its motion.
        motion::end_frame(window);
        launcher
    }
}

/// What the launcher's frame hands the views behind it (the scene, the rain, the painted sky).
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Pushed {
    keep: rain::Keep,
    performance: bool,
    tint: Option<u32>,
    blur: f32,
    rains: bool,
    accent: u32,
    painted: Option<(horizon_theme::night::Night, (f32, f32), f32)>,
    back: window_root::Back,
}

impl Launcher {
    /// Hears the finger leave the trackpad wherever the pointer is: the page's own scroll
    /// listener hears only what lands over it, and a pull let go over the rail must still
    /// spring back ([`glide::Rubber::lift`]). Paints nothing.
    fn rubber_lift(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.weak_entity();
        gpui::canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                let this = this.clone();
                window.on_mouse_event(move |ev: &gpui::ScrollEvent, phase, _, cx| {
                    if phase.bubble()
                        && matches!(
                            ev.touch_phase,
                            gpui::TouchPhase::Ended | gpui::TouchPhase::Cancelled
                        )
                    {
                        let _ = this.update(cx, |l, cx| {
                            if l.rubber.lift() {
                                cx.notify();
                            }
                        });
                    }
                });
            },
        )
        .absolute()
        .size(px(0.))
    }

    /// `horizon-launcher benchmark`: scroll the page a little on every frame, back to the top at
    /// the bottom, so the frame times measure scrolling.
    pub(crate) fn bench_scroll(&mut self, window: &mut Window) {
        let handle = &self.content_scroll.handle;
        let mut offset = handle.offset();
        offset.y -= px(24.);
        if -offset.y > handle.max_offset().y {
            offset.y = px(0.);
        }
        handle.set_offset(offset);
        window.request_animation_frame();
    }
}
