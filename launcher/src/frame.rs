//! The glass look's frame (the mockup's `launcher-app.tsx`): the sidebar plate with the
//! instances, the launcher's update, Discord and the links; the top bar with the
//! pages in a glass tab strip, the player, Microsoft sign-in and Settings; and the menus they open.
//! Dark appearance only for now (`docs/design-system.md`, "Glass").
use super::*;
use crate::glass_ui::{self as ui, white, Tone};
use crate::instances_page::java_line;
use gpui::{anchored, canvas, deferred, point};
use horizon_launcher::account::Player;
use horizon_launcher::instances::{Icon, Instance, Kind as InstanceKind};
use horizon_theme::glass::{fill, ink, radius};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// What a sidebar row says of its instance's game.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RowPhase {
    Running,
    Starting,
}

/// The instances whose games run: the one `client_run` names, while its game (`client`) runs.
pub(crate) fn running_ids(client: bool, run: Option<&(String, Instant)>) -> Vec<&str> {
    run.filter(|_| client)
        .map(|(id, _)| id.as_str())
        .into_iter()
        .collect()
}

/// The state line of the row of instance `id`, from the instances whose games run and the one a
/// start is under way for: only the row of that instance says so, whatever is selected.
pub(crate) fn row_phase(id: &str, running: &[&str], starting: Option<&str>) -> Option<RowPhase> {
    if running.contains(&id) {
        Some(RowPhase::Running)
    } else if starting == Some(id) {
        Some(RowPhase::Starting)
    } else {
        None
    }
}

/// The top bar's room at its right end.
const MARGIN: f32 = 14.;

/// The rail's width at rest (icons) and open (icons and names), while the pointer is on it.
pub const RAIL: f32 = 80.;
pub const RAIL_OPEN: f32 = 248.;
/// What drifting particles (Taiga's snow, Hypr Neon's streaks, leaves, petals) keep clear of in a
/// window of `w` by `h`: the title and top bars, the rail, and the text. Home's hero text sits in
/// the left column and its tabs below it, so the sky drifts through the top right between them;
/// every other page is text from the top bar down.
pub fn keep_clear(w: f32, h: f32, home: bool) -> rain::Keep {
    const TOP: f32 = 32. + MARGIN + theme::TOPBAR;
    const HERO: f32 = 400.;
    const HERO_WIDTH: f32 = 640.;
    let left = RAIL;
    let body = if home { HERO } else { TOP };
    rain::Keep([
        [0., 0., w, TOP],
        [0., 0., left, h],
        [left, TOP, HERO_WIDTH.min(w - left), (HERO - TOP).max(0.)],
        [left, body, w - left, (h - body).max(0.)],
        // The hero's right column: its version and What's new buttons, the invite-code field.
        [(w - 360.).max(left), TOP, 360., (HERO - TOP).max(0.)],
    ])
}

/// How the rail opens and shuts: quick, settling from a little past its width.
const RAIL_MOTION: horizon_theme::Motion = horizon_theme::Motion {
    name: "rail",
    ms: 320,
    curve: [0.22, 0.9, 0.3, 1.08],
};
/// Discord's own blurple, in every theme, and under the pointer.
const DISCORD: u32 = 0x5865F2;
const DISCORD_HOVER: u32 = 0x4752C4;

/// The rail's state: whether the pointer is on it, and where its last opening or shutting began.
#[derive(Default)]
pub struct Rail {
    pub hovered: bool,
    open: bool,
    since: Option<Instant>,
    from: f32,
    at: f32,
    /// The instance list's scroll, for the cue that more rows sit below.
    list: gpui::ScrollHandle,
    /// The web links shown in full while the instance list overflows (they fold into one row).
    links_open: bool,
}

impl Rail {
    /// How far open the rail is, 0 to 1 (a little past 1 as it settles). `pinned`: something it
    /// opened is still open (a row's menu), so it stays open without the pointer. Frames are asked
    /// for only while it moves; under reduced motion it jumps.
    pub fn progress(&mut self, window: &mut Window, pinned: bool) -> f32 {
        // `HORIZON_LAUNCHER_RAIL_OPEN=1` holds it open, for screenshots.
        static HELD: std::sync::LazyLock<bool> =
            std::sync::LazyLock::new(|| std::env::var_os("HORIZON_LAUNCHER_RAIL_OPEN").is_some());
        let want = self.hovered || pinned || *HELD;
        if want != self.open {
            self.open = want;
            self.from = self.at;
            self.since = Some(Instant::now());
        }
        let to = if want { 1. } else { 0. };
        let t = match self.since {
            Some(since) if !crate::motion::still() => {
                since.elapsed().as_secs_f32() / RAIL_MOTION.secs()
            }
            _ => 1.,
        };
        if t >= 1. {
            self.since = None;
            self.at = to;
            return to;
        }
        self.at = self.from + (to - self.from) * RAIL_MOTION.ease(t);
        window.request_animation_frame();
        self.at
    }
}

/// The ⋮ menu of a sidebar row while open: whose, and whether Delete… was pressed once.
#[derive(Clone, Default)]
pub struct RowMenu {
    pub open: Option<(String, bool)>,
    /// Where a press outside the open menu went down and whose menu it closed, so the
    /// row that press lands on can tell a toggle from a move to that row.
    pub closed_at: Option<(Point<Pixels>, String)>,
    /// Where each row was drawn last, by instance id: the menu opens beside its row.
    pub rows: Rc<RefCell<HashMap<String, Bounds<Pixels>>>>,
}

/// Records where the element it sits in is drawn, under `id`.
fn measure(rows: &Rc<RefCell<HashMap<String, Bounds<Pixels>>>>, id: String) -> impl IntoElement {
    let rows = rows.clone();
    canvas(
        move |bounds, _, _| {
            rows.borrow_mut().insert(id, bounds);
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

impl Launcher {
    /// An instance's icon (`InstanceIcon`), `size` square with no frame: Horizon's mark tile for
    /// Horizon's own instance; else its picture or the block chosen for it, round at 26 %; else
    /// its loader's or Minecraft's mark; else its initial on its colour (the accent when none was
    /// chosen), as `ColorTile` draws it.
    pub(super) fn glass_instance_icon(&mut self, i: &Instance, size: f32) -> AnyElement {
        if i.kind == InstanceKind::Default && i.icon.is_none() {
            return self.horizon_mark(size);
        }
        if let Some(picture) = self.instance_picture(i, size) {
            return instance_icons::centred(picture, size, self.scale).into_any_element();
        }
        let r = px((size * 0.26).round());
        let mut colour = self.look.accent;
        match &i.icon {
            Some(Icon::Colour(hex)) => {
                colour = u32::from_str_radix(hex.trim_start_matches('#'), 16).unwrap_or(colour);
            }
            Some(Icon::Texture(name)) => {
                if let Some(image) = self.texture_image(name, size) {
                    return gpui::img(image)
                        .flex_none()
                        .size(px(size))
                        .rounded(r)
                        .into_any_element();
                }
            }
            // A Horizon instance with no icon of its own: its initial on a colour of the
            // picker's, the same each time for the same instance, so several read apart on
            // the rail. Java and modded ones keep their game's or loader's mark.
            None if i.java.is_none() && i.kind != InstanceKind::Port => {
                let hash =
                    i.id.bytes()
                        .fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b)));
                let colours = crate::glass_instance::COLOURS;
                colour = colours[hash as usize % colours.len()];
            }
            None => {
                if let Some(mark) = self.instance_mark(i, size) {
                    return instance_icons::centred(mark, size, self.scale).into_any_element();
                }
            }
        }
        // Bricolage at the optical size a browser would pick for the letter.
        let letter = (size * 0.46).round();
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(size))
            .rounded(r)
            .bg(ui::color(colour))
            .font_family(if letter >= 40. {
                horizon_theme::glass::DISPLAY_FONT
            } else {
                horizon_theme::glass::HEADING_FONT
            })
            .font_weight(FontWeight::SEMIBOLD)
            .text_size(px(letter))
            .line_height(px(letter))
            .text_color(gpui::white())
            .child(instances_page::initial(&i.name))
            .into_any_element()
    }

    /// A sidebar row's state line and its dot (the mockup's `statusOf`), from what the launcher
    /// knows of the instance.
    fn row_state(&self, i: &Instance) -> (Tone, String) {
        let running = self.running_instances();
        let phase = row_phase(&i.id, &running, self.starting_instance.as_deref());
        if phase == Some(RowPhase::Running) {
            return (Tone::Live, tr("Running").into());
        }
        if phase == Some(RowPhase::Starting) {
            // The step the start is on, once it said one.
            let step = self.play_step.now().unwrap_or(tr("Starting"));
            return (Tone::Busy, step.into());
        }
        match i.kind {
            InstanceKind::Default | InstanceKind::Own => {
                let tag = self.version_of(i).cloned();
                let prepared = tag.as_deref().is_some_and(backend::is_prepared);
                match (&i.java, &tag, &i.version) {
                    (Some(java), _, _) => (Tone::Live, java_line(java)),
                    (None, None, Some(own)) => (
                        Tone::Warn,
                        trf("{version} is not installed", &[("version", own)]),
                    ),
                    (None, None, None) => (Tone::Off, tr("No version installed").into()),
                    // Following the launcher's version, which has a newer one waiting.
                    (None, Some(_), None) if self.updates.horizon.is_some() => (
                        Tone::Accent(self.look.accent_soft),
                        tr("Update available").into(),
                    ),
                    (None, Some(_), _) if !prepared => (Tone::Warn, tr("Needs preparing").into()),
                    (None, Some(tag), _) if self.native_build_of(tag).is_some() => {
                        let build = self.native_build_of(tag).unwrap_or_default();
                        (
                            Tone::Live,
                            trf(
                                "Native build · {version}",
                                &[("version", &build.horizon_short())],
                            ),
                        )
                    }
                    (None, Some(tag), Some(_)) => (Tone::Live, format!("{} · {tag}", tr("Ready"))),
                    (None, Some(_), None) => (Tone::Live, tr("Ready").into()),
                }
            }
            InstanceKind::Port => {
                let slug = &i.id["port:".len()..];
                let summary = self.packs.iter().find(|p| p.slug == slug);
                (
                    Tone::Live,
                    summary.map_or_else(|| tr("Modpack").into(), |p| p.summary()),
                )
            }
            InstanceKind::Pack => (Tone::Off, tr("From Horizon's registry").into()),
        }
    }

    /// The instances by group (`sections` in the mockup): those without a group first.
    /// `open`: the rail shows names (else icons alone, the name on hover); `label`: how far the
    /// names have faded in.
    fn glass_instances(
        &mut self,
        open: bool,
        label: f32,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let t = self.theme;
        let selected = self.selected_instance().map(|i| i.id.clone());
        let on_packs = self.page == Page::Mods && self.mods.on_modpacks();
        let mut out = Vec::new();
        let mut list = div().flex().flex_col().gap(px(4.));
        let flush = |list: Div, out: &mut Vec<AnyElement>| {
            out.push(list.into_any_element());
            div().flex().flex_col().gap(px(4.))
        };
        let mut group_key: Option<String> = None;
        for (order, i) in self.instances.list.clone().into_iter().enumerate() {
            let key = i.group.as_deref().map(str::to_lowercase);
            if key != group_key {
                list = flush(list, &mut out);
                group_key = key;
                if let Some(g) = i.group.as_ref().filter(|_| open) {
                    out.push(
                        ui::text(12., FontWeight::MEDIUM, ink::DIM)
                            .px(px(8.))
                            .pt(px(16.))
                            .pb(px(6.))
                            .opacity(label)
                            .whitespace_nowrap()
                            .child(g.clone())
                            .into_any_element(),
                    );
                }
            }
            // As in the mockup, the chosen instance stays marked on every page, unless a ported
            // pack's page is open: that row is the one shown then.
            let room_key = SharedString::from(format!("rail-name-{}", i.id));
            let cut = ui::cut(
                cx,
                &self.rooms,
                &room_key,
                &i.name,
                horizon_theme::glass::FONT,
                14.,
                FontWeight::SEMIBOLD,
            );
            let current = match i.kind {
                InstanceKind::Default | InstanceKind::Own => {
                    !(on_packs && self.pack_open.is_some()) && selected.as_ref() == Some(&i.id)
                }
                InstanceKind::Pack => {
                    !(on_packs && self.pack_open.is_some())
                        && selected.as_ref() == Some(&i.id)
                        && crate::instances_page::registry_pack_on_home(
                            &self.instances.list,
                            &i.work,
                        )
                        .is_some()
                }
                InstanceKind::Port => {
                    on_packs && self.pack_open.as_deref() == Some(&i.id["port:".len()..])
                }
            };
            let state = self.row_state(&i);
            let icon = self.glass_instance_icon(&i, 38.);
            let clicked = i.clone();
            let menu_open = self
                .row_menu
                .open
                .as_ref()
                .is_some_and(|(id, _)| *id == i.id);
            let menu_id = i.id.clone();
            // A right click on the row opens the same menu the ⋮ does.
            let right_id = i.id.clone();
            let more = div()
                .absolute()
                .top_0()
                .bottom_0()
                .right(px(6.))
                .flex()
                .items_center()
                .child(
                    ui::icon_button(
                        format!("side-more-{}", i.id),
                        tr("More"),
                        "more-vertical",
                        32.,
                        18.,
                        radius::SMALL,
                        menu_open,
                        &t,
                    )
                    .on_click(cx.listener(
                        move |this, event: &ClickEvent, _, cx| {
                            // Consume the shared close record too, so this press cannot
                            // swallow a later one at the same position.
                            this.menu_closed_at = None;
                            let press_at = match event {
                                ClickEvent::Mouse(click) => Some(click.down.position),
                                _ => None,
                            };
                            this.row_menu.open = row_menu_after_press_closed(
                                this.row_menu.open.take(),
                                this.row_menu.closed_at.take(),
                                press_at,
                                &menu_id,
                            );
                            cx.notify();
                        },
                    )),
                );
            list = list.child(crate::motion::enter(
                ElementId::named_usize(format!("side-enter-{}", i.id), 0),
                order,
                div()
                    .relative()
                    .child(measure(&self.row_menu.rows, i.id.clone()))
                    .child(
                        ui::row(
                            format!("side-instance-{}", i.id),
                            current,
                            if open { 40. } else { 8. },
                            &t,
                        )
                        .child(div().relative().flex_none().child(icon))
                        .child(
                            ui::row_text(i.name.clone(), state)
                                .overflow_hidden()
                                .opacity(label)
                                .child(ui::room(&self.rooms, room_key.clone())),
                        )
                        // Narrow, icons alone; open, a name too long for the row is cut: the full
                        // name on hover either way.
                        .when(!open || cut, |d| d.tooltip(ui::tip(i.name.clone())))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            match clicked.kind {
                                InstanceKind::Default | InstanceKind::Own => {
                                    this.select_instance(&clicked);
                                    this.go(Page::Play);
                                }
                                InstanceKind::Port => {
                                    this.show_modpack(Some(clicked.id["port:".len()..].into()))
                                }
                                InstanceKind::Pack => this.open_registry_pack_home(&clicked.work),
                            }
                            cx.notify();
                        }))
                        // The ⋮ menu, from a right click anywhere on the row.
                        .on_mouse_down(
                            gpui::MouseButton::Right,
                            cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                                // The open menu's mouse-down-out already closed it on this
                                // press: `closed_at` says whose it was, so this row's own
                                // menu stays closed while another row's opens instead.
                                this.menu_closed_at = None;
                                this.row_menu.open = row_menu_after_press_closed(
                                    this.row_menu.open.take(),
                                    this.row_menu.closed_at.take(),
                                    Some(event.position),
                                    &right_id,
                                );
                                cx.notify();
                            }),
                        ),
                    )
                    .when(open, |d| d.child(more)),
            ));
        }
        out.push(list.into_any_element());
        out
    }

    /// The rail: a strip of instance icons that opens into names, states and links while the
    /// pointer is on it (or one of its menus is open). It opens over the page, which keeps the
    /// collapsed rail's room, so the page never moves or squeezes under the pointer. Its foot keeps the launcher's update, Sculk's card, Discord,
    /// the project's links, Settings and the version.
    pub(super) fn glass_rail(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let soft = self.look.accent_soft;
        self.load_packs();
        let pinned = self.row_menu.open.is_some();
        let p = self.rail.progress(window, pinned);
        let open = p > 0.5;
        // Names and lines fade in over the second half of the opening, as the width arrives.
        let label = ((p - 0.35) / 0.65).clamp(0., 1.);
        let fade = move |d: Div| d.min_w_0().overflow_hidden().opacity(label);

        // A rail button: an icon, its name beside it once the rail opens.
        let button = |id: SharedString, icon: &'static str, name: SharedString, active: bool| {
            let a11y_id = id.clone();
            let label = name.clone();
            crate::a11y::control(
                a11y_id,
                keyboard(
                    track_hover(
                        div()
                            .id(id.clone())
                            .relative()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(12.))
                            .w_full()
                            .h(px(42.))
                            .px(px(17.5))
                            .rounded(px(radius::ROW))
                            .when(active, |d| d.bg(white(fill::ACTIVE)))
                            .cursor_pointer()
                            .child(ui::hover_edge(&id, radius::ROW, fill::ROW_HOVER))
                            .child(ui::icon(icon, 19., white(ink::SOFT)).relative())
                            .child(
                                fade(ui::text(14., FontWeight::MEDIUM, ink::STRONG).relative())
                                    .whitespace_nowrap()
                                    .child(name.clone()),
                            )
                            // Narrow, the rail shows icons alone: the name on hover.
                            .when(!open, |d| d.tooltip(ui::tip(name))),
                        id,
                    ),
                    &t,
                ),
                gpui::Role::Button,
                label,
            )
        };

        // Add instance: a faint wash of the accent, not the sun gradient, so Play stays the one
        // bright button on Home.
        let add = crate::a11y::control(
            "add-instance",
            keyboard(
                track_hover(
                    div()
                        .id("add-instance")
                        .relative()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(12.))
                        .w_full()
                        .h(px(42.))
                        .px(px(17.5))
                        .rounded(px(radius::ROW))
                        .bg(ui::color(self.look.accent).opacity(0.08))
                        .hover(|s| s.bg(ui::color(self.look.accent).opacity(0.16)))
                        .active(|s| s.bg(ui::color(self.look.accent).opacity(0.26)))
                        .cursor_pointer()
                        .child(ui::icon("plus-sign", 19., ui::color(soft)))
                        .child(
                            fade(ui::text(14., FontWeight::SEMIBOLD, ink::FULL))
                                .whitespace_nowrap()
                                .child(tr("Add instance")),
                        )
                        .when(!open, |d| d.tooltip(ui::tip(tr("Add instance"))))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.open_instance_dialog(None);
                            cx.notify();
                        })),
                    "add-instance".into(),
                ),
                &t,
            ),
            gpui::Role::Button,
            tr("Add instance"),
        );

        let mut list = div()
            .id("side-list")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.rail.list)
            .children(self.glass_instances(open, label, cx));

        // The player's hosted servers, one more section under the instances.
        let servers: Vec<_> = self
            .servers
            .sidebar_list()
            .map(<[_]>::to_vec)
            .unwrap_or_else(|| self.side_servers.clone());
        if !servers.is_empty() {
            list = list.child(
                div()
                    .h(px(22.))
                    .flex()
                    .items_end()
                    .px(px(8.))
                    .pb(px(4.))
                    .child(
                        fade(ui::text(12., FontWeight::MEDIUM, ink::DIM))
                            .whitespace_nowrap()
                            .child(tr("Servers")),
                    ),
            );
        }
        let mut server_rows = div().flex().flex_col().gap(px(2.));
        for e in &servers {
            let up = self.servers.is_up(&e.dir);
            let shown = self.page == Page::Servers && self.servers.open.as_ref() == Some(&e.dir);
            let dir = e.dir.clone();
            server_rows = server_rows.child(
                ui::row(format!("side-server-{}", e.dir.display()), shown, 8., &t)
                    .child(
                        div()
                            .relative()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size(px(38.))
                            .rounded(px(radius::CONTROL))
                            .bg(white(fill::BUTTON))
                            .child(ui::icon("computer-terminal-01", 18., white(ink::STRONG))),
                    )
                    .child(fade(ui::row_text(
                        e.name.clone(),
                        if up {
                            (Tone::Live, tr("Running").into())
                        } else {
                            (Tone::Off, tr("Stopped").into())
                        },
                    )))
                    .when(!open, |d| d.tooltip(ui::tip(e.name.clone())))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.open_server(dir.clone());
                        this.go(Page::Servers);
                        cx.notify();
                    })),
            );
        }
        let list = list.child(server_rows);
        // More rows than the rail shows: the web links fold into one row, and while rows sit
        // below the list's foot a fade and a "More" pill say so; the pill scrolls to them.
        let rows = self.instances.list.len() + servers.len();
        let overflows = 52. * rows as f32 > f32::from(window.viewport_size().height) - 420.;
        let scroll = self.rail.list.clone();
        // Before the list's first layout the handle knows no height: the estimate stands in.
        let below = match scroll.max_offset().y {
            max if max == px(0.) => overflows,
            max => max + scroll.offset().y > px(2.),
        };
        let more = div()
            .id("rail-more")
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .gap(px(4.))
            .h(px(24.))
            .px(px(10.))
            .rounded_full()
            .bg(white(fill::ACTIVE))
            .cursor_pointer()
            .child(ui::icon("arrow-down-01", 14., white(ink::STRONG)))
            .when(open, |d| {
                d.child(
                    fade(ui::text(12., FontWeight::MEDIUM, ink::STRONG))
                        .whitespace_nowrap()
                        .child(tr("More")),
                )
            })
            .when(!open, |d| d.tooltip(ui::tip(tr("More instances below"))))
            .on_click(move |_, _, _| scroll.scroll_to_bottom());
        let more = crate::a11y::control(
            "rail-more",
            more,
            gpui::Role::Button,
            tr("More instances below"),
        );
        // The fade sits over the list's last rows; the pill gets its own line under them, so it
        // never covers a tile.
        let list = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap(px(6.))
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(crate::pad_nav::viewport_scope(list))
                    .when(below, |d| {
                        d.child(
                            div()
                                .absolute()
                                .left_0()
                                .right_0()
                                .bottom_0()
                                .h(px(28.))
                                .bg(gpui::linear_gradient(
                                    180.,
                                    gpui::linear_color_stop(gpui::black().opacity(0.), 0.),
                                    gpui::linear_color_stop(gpui::black().opacity(0.3), 1.),
                                )),
                        )
                    }),
            )
            .when(below, |d| {
                d.child(div().flex().flex_none().justify_center().child(more))
            });

        // A hairline set in from the rail's sides: between the instances and the buttons, and
        // between Settings and the version.
        let rule = || {
            div()
                .flex_none()
                .h(px(1.))
                .mx(px(10.))
                .my(px(4.))
                .bg(white(0.1))
        };
        let mut foot = div()
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(2.))
            .pt(px(4.))
            .child(rule());
        // The launcher's own update: the card while open; a dot on Settings while narrow.
        let notice = self.launcher_update().sidebar();
        if open {
            foot = foot.children(notice.map(|notice| self.rail_update_card(notice, soft, cx)));
        }

        // Horizon-free: the fork's repository, above the Discord button.
        if backend::OFFLINE_PLAY {
            foot = foot.child(
                button(
                    "horizon-free".into(),
                    "globe-02",
                    "Horizon-Free".into(),
                    false,
                )
                .on_click(move |_, _, cx| cx.open_url("https://github.com/0CYBER/horizon-free")),
            );
        }
        // Discord keeps its own blurple in every theme, as the icon at rest and the fill under the
        // pointer, so it never reads as the selected page. No pulse.
        if !self.links.discord.is_empty() {
            let url = self.links.discord.clone();
            let did = SharedString::from("discord");
            let hovered = crate::hover_is(&did);
            foot = foot.child(crate::a11y::control(
                "discord",
                keyboard(
                    track_hover(
                        div()
                            .id(did.clone())
                            .relative()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(12.))
                            .w_full()
                            .h(px(42.))
                            .mb(px(4.))
                            .px(px(17.5))
                            .rounded(px(radius::ROW))
                            .when(hovered, |d| d.bg(ui::color(DISCORD_HOVER)))
                            .cursor_pointer()
                            .child(ui::icon(
                                "discord",
                                19.,
                                if hovered {
                                    gpui::white()
                                } else {
                                    ui::color(DISCORD)
                                },
                            ))
                            .child(
                                fade(ui::text(14., FontWeight::SEMIBOLD, 1.))
                                    .text_color(if hovered {
                                        gpui::white()
                                    } else {
                                        white(ink::STRONG)
                                    })
                                    .whitespace_nowrap()
                                    .child(tr("Join the Discord")),
                            )
                            .when(!open, |d| d.tooltip(ui::tip(tr("Join the Discord"))))
                            .on_click(move |_, _, cx| cx.open_url(&url)),
                        did,
                    ),
                    &t,
                ),
                gpui::Role::Button,
                tr("Join the Discord"),
            ));
        }
        let links = [
            ("docs", tr("Documentation"), "book", self.links.docs.clone()),
            (
                "website",
                tr("Website"),
                "globe-02",
                self.links.website.clone(),
            ),
        ];
        // While the instances overflow, the links fold into one row the player can open.
        let folded = overflows && !self.rail.links_open;
        if overflows && links.iter().any(|(.., url)| !url.is_empty()) {
            let (name, icon) = if folded {
                (tr("More links"), "more-horizontal")
            } else {
                (tr("Fewer links"), "chevron-down")
            };
            foot = foot.child(
                button("rail-links".into(), icon, name.into(), false).on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        this.rail.links_open = !this.rail.links_open;
                        cx.notify();
                    },
                )),
            );
        }
        for (id, name, icon, url) in links {
            if url.is_empty() || folded {
                continue;
            }
            foot = foot.child(
                button(SharedString::from(id), icon, name.into(), false)
                    .on_click(move |_, _, cx| cx.open_url(&url)),
            );
        }
        let settings_open = self.page == Page::Settings;
        foot = foot.child(
            button(
                "rail-settings".into(),
                "sliders-horizontal",
                tr("Settings").into(),
                settings_open,
            )
            .child(
                // The launcher's update waits: a dot on Settings while the rail is narrow.
                div()
                    .absolute()
                    .top(px(9.))
                    .left(px(27.))
                    .when(open || notice.is_none(), |d| d.invisible())
                    .child(ui::dot(Tone::Accent(soft))),
            )
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.go(Page::Settings);
                cx.notify();
            })),
        );
        // The launcher's version under it: "Launcher 0.2.35 (Horizon 0.2.98)" open. Narrow, the
        // rail is 80px and that line does not fit, so the numbers stack: 0.2.35 over (0.2.98),
        // the Horizon launcher it is built from. The whole label is the tooltip.
        let label = backend::launcher_version_label();
        let version: SharedString = if open {
            trf("Launcher {version}", &[("version", &label)]).into()
        } else {
            backend::VERSION.into()
        };
        let horizon: SharedString = format!("({})", backend::UPSTREAM_VERSION.trim()).into();
        foot = foot.child(rule()).child(
            div()
                .flex()
                .flex_col()
                .justify_center()
                .items_center()
                .h(px(if open { 20. } else { 27. }))
                .px(px(if open { 12. } else { 0. }))
                .child(
                    ui::text(11.5, FontWeight::NORMAL, ink::DIM)
                        .id("launcher-version")
                        .whitespace_nowrap()
                        .truncate()
                        .child(version)
                        .when(!open, |d| {
                            d.tooltip(ui::tip(trf("Launcher {version}", &[("version", &label)])))
                        })
                        // Horizon-free: seven clicks reveal the developer options (`dev_options`).
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.version_clicked();
                            cx.notify();
                        })),
                )
                .when(!open, |d| {
                    d.child(
                        ui::text(9.5, FontWeight::NORMAL, ink::DIM)
                            .whitespace_nowrap()
                            .truncate()
                            .child(horizon),
                    )
                }),
        );

        let width = RAIL + (RAIL_OPEN - RAIL) * p;
        // Flush with the window's left edge in the top bar's solid colour, so the two make one
        // frame around the page and the column runs on unbroken under the bar.
        div()
            .relative()
            .bg(crate::glass::frame_fill())
            .id("rail")
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(10.))
            .w(px(width))
            .px(px(12.))
            .py(px(12.))
            .overflow_hidden()
            // Open, it lies over the page: a shadow lifts it off what it covers.
            .when(p > 0.02, |d| d.shadow_lg())
            .occlude()
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                this.rail.hovered = *hovered;
                cx.notify();
            }))
            .child(add)
            .child(list.relative())
            .child(foot.relative())
    }

    /// The launcher's own update, as a card at the open rail's foot (while one downloads, waits,
    /// or could not be applied).
    fn rail_update_card(&self, notice: UpdateNotice<'_>, soft: u32, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let card = |title: String, right: Option<String>| {
            div()
                .flex()
                .flex_col()
                .mb(px(6.))
                .rounded(px(radius::ROW))
                .bg(white(fill::FIELD))
                .p(px(12.))
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .justify_between()
                        .child(
                            ui::text(13.5, FontWeight::SEMIBOLD, ink::FULL)
                                .flex_1()
                                .min_w_0()
                                .child(title),
                        )
                        .children(right.map(|r| {
                            ui::tabular(ui::text(12.5, FontWeight::NORMAL, ink::NOTE)).child(r)
                        })),
                )
        };
        match notice {
            UpdateNotice::Downloading(version, f) => card(
                trf("Launcher {version}", &[("version", version)]),
                Some(format!("{:.0}%", f * 100.)),
            )
            .child(div().mt(px(10.)).child(ui::bar(f, soft))),
            UpdateNotice::Ready { version, .. } => {
                card(tr("A new version is available").to_string(), None)
                    .child(
                        ui::text(12.5, FontWeight::NORMAL, ink::NOTE)
                            .mt(px(4.))
                            .child(self.launcher_ready_note(version)),
                    )
                    .child(
                        self.update_button(
                            ui::solid("update-launcher", tr("Update now"), 32., 13., &t)
                                .mt(px(10.))
                                .w_full(),
                            UpdateAction::Apply,
                            cx,
                        ),
                    )
            }
            UpdateNotice::Recovery {
                error, download, ..
            } => card(tr("A new version is available").to_string(), None)
                .child(
                    ui::text(12.5, FontWeight::NORMAL, ink::NOTE)
                        .mt(px(6.))
                        .child(self.launcher_update_help(error)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .mt(px(10.))
                        .when_some(download, |actions, action| {
                            actions.child(
                                self.update_button(
                                    ui::solid(
                                        "download-launcher",
                                        tr("Download again"),
                                        32.,
                                        13.,
                                        &t,
                                    )
                                    .w_full(),
                                    action,
                                    cx,
                                ),
                            )
                        })
                        .child(
                            self.dismiss_update_button(
                                ui::solid("dismiss-launcher-update", tr("Dismiss"), 32., 13., &t)
                                    .w_full(),
                                cx,
                            ),
                        ),
                ),
        }
    }

    /// The glass top bar, across the window above the rail and the page: the edition switch over
    /// the rail, the pages, then search (the palette), the last native build's log and the player.
    /// Launcher settings live in the rail.
    pub(super) fn glass_topbar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let has_smp = self.official_smp_address().is_some();
        let compact = self.window_width < crate::glass_home::COMPACT;
        // Near the window's smallest width (960) the page tabs need all the room: the player is
        // only a face and Sign in only its logo, each with a tooltip.
        let tight = crate::glass_smp::topbar_tight(self.window_width, has_smp);
        let search_compact = crate::glass_smp::topbar_search_compact(
            self.window_width,
            compact,
            has_smp,
            self.accounts.selected().is_none(),
        );
        let mark = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w(px(RAIL))
            .child(self.edition_switch(cx));
        let mut tabs = div()
            .flex()
            .items_center()
            .gap(px(if compact { 2. } else { 4. }))
            .min_w_0();
        for (page, label, _) in Page::in_top_bar(self.wardrobe_shown()) {
            let mut item = ui::nav_tab(format!("nav-{label}"), tr(label), self.page == page, &t);
            if compact {
                item = item.px(px(8.));
            }
            tabs = tabs.child(
                item.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.go(page);
                    cx.notify();
                })),
            );
        }
        let performance = self.settings.performance();
        let strip = self.nav_strip.render(tabs, &t, performance, window);

        let (name, how) = self.who_plays();
        let player = name.clone();
        let face = match self.accounts.player() {
            Player::Microsoft(_) => self.accounts.selected().map(|a| a.uuid.clone()),
            _ => Some(profile_heads::offline_key(&name)),
        };
        let open = self.account_menu;
        // Signed out, the chip is only the face: the Sign in with Microsoft button beside it
        // says it once, and the page tabs keep their room.
        let signed_in = face.is_some() && !tight;
        let chip =
            div()
                .id("account")
                .relative()
                .when(tight, |d| d.tooltip(ui::tip(name.clone())))
                .flex()
                .items_center()
                .gap(px(10.))
                .h(px(44.))
                .pl(px(8.))
                .pr(px(12.))
                .rounded(px(radius::ROW))
                .bg(white(if open { fill::ACTIVE } else { fill::ROW_HOVER }))
                .when(!open, |d| d.hover(|s| s.bg(white(0.09))))
                .cursor_pointer()
                .child(
                    self.profile_heads
                        .draw(face.as_deref(), 26., 7., self.scale, &t),
                )
                .children(signed_in.then(|| {
                    div()
                        .flex()
                        .flex_col()
                        .max_w(px(if compact { 100. } else { 150. }))
                        .child(
                            ui::text(14., FontWeight::SEMIBOLD, ink::FULL)
                                .line_height(px(17.))
                                .truncate()
                                .child(name),
                        )
                        .children((!compact).then(|| {
                            ui::text(12., FontWeight::NORMAL, ink::QUIET)
                                .line_height(px(15.))
                                .child(how)
                        }))
                }))
                .child(
                    ui::icon("arrow-down-01", 16., white(ink::FAINT))
                        .ml(px(4.))
                        .with_transformation(gpui::Transformation::rotate(gpui::radians(
                            if open { std::f32::consts::PI } else { 0. },
                        ))),
                )
                .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                    if this.closed_by_this_press(event) {
                        return;
                    }
                    this.account_menu = !this.account_menu;
                    if this.account_menu {
                        this.replace_accounts(Accounts::load());
                        this.load_profile_heads();
                    }
                    cx.notify();
                }));
        let label: SharedString = match &face {
            Some(_) => {
                horizon_launcher::i18n::trf("Switch player: {name}", &[("name", &player)]).into()
            }
            None => horizon_launcher::i18n::tr("Account menu").into(),
        };
        let chip = crate::a11y::control("account", chip, gpui::Role::Button, label);
        let account = div()
            .relative()
            .child(keyboard(chip, &t))
            .children(self.glass_account_menu(cx));

        // Signing in with Microsoft, while nobody is: the mockup's button. Horizon-free has no
        // Microsoft sign-in (offline play is the whole point), so the button stays out.
        let sign_in = (!backend::OFFLINE_PLAY
            && !matches!(self.accounts.player(), Player::Microsoft(_)))
        .then(|| {
            crate::a11y::control(
                "topbar-sign-in",
                keyboard(
                    div()
                        .id("topbar-sign-in")
                        .relative()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .h(px(44.))
                        .px(px(if tight { 14. } else { 16. }))
                        .rounded(px(radius::ROW))
                        .bg(white(fill::BUTTON))
                        .hover(|s| s.bg(white(fill::BUTTON_HOVER)))
                        .cursor_pointer()
                        .child(microsoft::logo(16.))
                        .when(!tight, |d| {
                            d.child(
                                ui::text(14., FontWeight::MEDIUM, ink::FULL)
                                    .child(tr("Sign in with Microsoft")),
                            )
                        })
                        .when(tight, |d| d.tooltip(ui::tip(tr("Sign in with Microsoft"))))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.start_sign_in();
                            cx.notify();
                        })),
                    &t,
                ),
                gpui::Role::Button,
                tr("Sign in with Microsoft"),
            )
        });
        // Subtle Sponsor link in the top bar so it stays accessible without cluttering Versions.
        let sponsor = (!self.links.sponsor.is_empty()).then(|| {
            let url = self.links.sponsor.clone();
            let sp_id = SharedString::from("topbar-sponsor");
            crate::a11y::control(
                "topbar-sponsor",
                keyboard(
                    track_hover(
                        div()
                            .id(sp_id.clone())
                            .relative()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .gap(px(7.))
                            .h(px(38.))
                            .when(compact, |d| d.w(px(38.)))
                            .when(!compact, |d| d.px(px(12.)))
                            .rounded(px(radius::CONTROL))
                            .bg(white(fill::ROW_HOVER))
                            .cursor_pointer()
                            .child(ui::hover_edge(&sp_id, radius::CONTROL, fill::HOVER))
                            .child(ui::icon("favourite", 15., white(ink::SOFT)).relative())
                            .when(!compact, |d| {
                                d.child(
                                    ui::text(13.5, FontWeight::MEDIUM, ink::STRONG)
                                        .relative()
                                        .child(tr("Sponsor")),
                                )
                            })
                            .when(compact, |d| d.tooltip(ui::tip(tr("Sponsor"))))
                            .on_click(move |_, _, cx| cx.open_url(&url)),
                        sp_id,
                    ),
                    &t,
                ),
                gpui::Role::Button,
                tr("Sponsor"),
            )
        });
        // Search: the palette (⌘K or Ctrl+K anywhere), as a field-shaped button.
        let sid = SharedString::from("topbar-search");
        let key: &str = if cfg!(target_os = "macos") {
            "⌘K"
        } else {
            tr("Ctrl K")
        };
        let search = crate::a11y::control(
            "topbar-search",
            keyboard(
                track_hover(
                    div()
                        .id(sid.clone())
                        .relative()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(10.))
                        .h(px(38.))
                        .w(px(if search_compact { 38. } else { 230. }))
                        .when(search_compact, |d| d.justify_center())
                        .when(!search_compact, |d| d.px(px(12.)))
                        .rounded(px(radius::CONTROL))
                        .bg(white(fill::FIELD))
                        .cursor_pointer()
                        .child(ui::hover_edge(&sid, radius::CONTROL, fill::HOVER))
                        .child(ui::icon("search-01", 16., white(ink::QUIET)).relative())
                        .when(!search_compact, |d| {
                            d.child(
                                ui::text(13.5, FontWeight::NORMAL, ink::QUIET)
                                    .relative()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(tr("Search…")),
                            )
                            .child(
                                ui::text(11.5, FontWeight::MEDIUM, ink::DIM)
                                    .relative()
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .h(px(20.))
                                    .px(px(6.))
                                    .rounded(px(5.))
                                    .child(key.to_string()),
                            )
                        })
                        .when(search_compact, |d| d.tooltip(ui::tip(tr("Search…"))))
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.palette_toggle(window, cx);
                            cx.notify();
                        })),
                    sid,
                ),
                &t,
            ),
            gpui::Role::Button,
            tr("Search…"),
        );
        let smp_pill = self.glass_smp_topbar_pill(cx);
        // The build log isn't a top-bar button: it pushed the pages off the bar during a build.
        // It opens from the build card and from each mod's menu.
        // Flush across the window's top in the rail's solid colour, so the two read as one frame
        // around the page.
        div()
            .bg(crate::glass::frame_fill())
            .flex()
            .flex_none()
            .items_center()
            .gap(px(12.))
            .h(px(64.))
            .pr(px(MARGIN))
            .child(mark)
            .child(strip)
            .children(self.toast_in_topbar())
            .child(
                div()
                    .ml_auto()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(8.))
                    .children(smp_pill)
                    .children(sponsor)
                    .child(search)
                    .child(account)
                    .children(sign_in),
            )
    }

    /// The menu under the player (`Switch player`): everyone who can play, then Manage accounts.
    fn glass_account_menu(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if !self.account_menu {
            return None;
        }
        let t = self.theme;
        let soft = self.look.accent_soft;
        let now = self.accounts.player();
        let mut menu = ui::drop_in("account-menu", ui::popover(250.))
            .id("account-menu")
            .occlude()
            .on_mouse_down_out(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                this.account_menu = false;
                this.menu_closed_at = Some(event.position);
                cx.notify();
            }));
        for (i, row) in self.players().into_iter().enumerate() {
            let chosen = row.player == now;
            let who = row.player.clone();
            let name = row.name.clone();
            // The mockup's rows say only "Offline"; the old menu's longer line stays there.
            let how = if row.player == Player::GameName {
                tr("Offline")
            } else {
                row.subtitle
            };
            let id = SharedString::from(format!("account-pick-{i}"));
            menu = menu.child(keyboard(
                track_hover(
                    div()
                        .id(id.clone())
                        .relative()
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .h(px(48.))
                        .px(px(10.))
                        .rounded(px(radius::CONTROL))
                        .cursor_pointer()
                        .child(hover_layer(&id, white(0.07), radius::CONTROL, 0.))
                        .child(
                            div().relative().size(px(30.)).child(
                                self.profile_heads.draw(
                                    match &who {
                                        Player::Microsoft(uuid) => Some(uuid.clone()),
                                        _ => Some(profile_heads::offline_key(&name)),
                                    }
                                    .as_deref(),
                                    30.,
                                    8.,
                                    self.scale,
                                    &t,
                                ),
                            ),
                        )
                        .child(
                            div()
                                .relative()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    ui::text(14., FontWeight::MEDIUM, ink::FULL)
                                        .truncate()
                                        .child(row.name),
                                )
                                .child(
                                    ui::text(12., FontWeight::NORMAL, ink::FAINT)
                                        .when(row.needs_sign_in, |d| d.text_color(ui::warn()))
                                        .truncate()
                                        .child(how),
                                ),
                        )
                        .when(chosen, |d| {
                            d.child(ui::icon("tick-02", 16., ui::color(soft)).relative())
                        })
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.play_as(who.clone());
                            cx.notify();
                        })),
                    id,
                ),
                &t,
            ));
        }
        menu = menu.child(div().mt(px(4.)).child(
            ui::menu_row("account-manage", "user", tr("Manage accounts"), false, &t).on_click(
                cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.account_menu = false;
                    this.go(Page::Settings);
                    cx.notify();
                }),
            ),
        ));
        Some(deferred(
            div().absolute().top(px(52.)).right_0().child(menu),
        ))
    }

    /// The ⋮ menu of a sidebar row, beside it: Edit…, Duplicate…, Open folder, Export…,
    /// launch settings, the desktop shortcut, then Delete… (asked twice). Each acts on that instance.
    pub(super) fn row_menu(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (id, confirm) = self.row_menu.open.clone()?;
        let Some(instance) = self.instances.list.iter().find(|i| i.id == id).cloned() else {
            self.row_menu.open = None;
            return None;
        };
        let row = self.row_menu.rows.borrow().get(&id).copied()?;
        let t = self.theme;
        let viewport = window.viewport_size();
        let height = f32::from(viewport.height);
        // The mockup's `rect.right + 12`, `min(rect.top - 8, innerHeight - 330)`: its ⋮ button
        // ends 6 px inside the row and sits in the row's middle.
        let x = f32::from(row.origin.x + row.size.width) - 6. + 12.;
        let button_top = f32::from(row.origin.y) + (f32::from(row.size.height) - 32.) / 2.;
        // The note under Remove… takes a few lines more.
        let tall = if confirm && instance.kind == InstanceKind::Default {
            420.
        } else {
            330.
        };
        let y = (button_top - 8.).min(height - tall).max(8.);
        let item = |key: &'static str, icon: &'static str, label: String| {
            ui::menu_row(format!("row-menu-{key}"), icon, label, false, &t)
        };
        let pick = |this: &mut Launcher, i: &Instance| {
            this.row_menu.open = None;
            this.select_instance(i);
            this.go(Page::Play);
        };
        let (edit, copy, export, launch, shortcut) = (
            instance.clone(),
            instance.clone(),
            instance.clone(),
            instance.clone(),
            instance.clone(),
        );
        let home = instance.home.clone();
        let labels = [
            tr("Edit…"),
            tr("Duplicate…"),
            tr("Open folder"),
            tr("Export…"),
            tr("Launch…"),
            if self.has_shortcut(&instance.id) {
                tr("Remove the desktop shortcut")
            } else {
                tr("Create a desktop shortcut")
            },
            if instance.kind == InstanceKind::Default {
                if confirm {
                    tr("Click again to remove")
                } else {
                    tr("Remove…")
                }
            } else if confirm {
                tr("Click again to delete")
            } else {
                tr("Delete…")
            },
        ];
        let [edit_label, copy_label, folder_label, export_label, launch_label, shortcut_label, delete_label] =
            labels;
        let viewport_width = f32::from(viewport.width);
        let width = ui::menu_content_width(window, &labels)
            .max(250.)
            .min((viewport_width - 16.).max(0.));
        let x = x.min(viewport_width - width - 8.).max(8.);
        let mut menu = ui::drop_in("row-menu", ui::popover(width))
            .id("row-menu")
            .occlude()
            .on_mouse_down_out(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                this.row_menu.closed_at = this
                    .row_menu
                    .open
                    .take()
                    .map(|(owner, _)| (event.position, owner));
                this.menu_closed_at = Some(event.position);
                cx.notify();
            }))
            .child(
                item("edit", "pencil-edit-02", edit_label.into()).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        this.row_menu.open = None;
                        this.open_instance_sheet(edit.clone(), glass_sheet::SheetTab::General);
                        cx.notify();
                    },
                )),
            )
            .child(
                item("duplicate", "copy-01", copy_label.into()).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        pick(this, &copy);
                        this.start_copy();
                        cx.notify();
                    },
                )),
            )
            .child(
                item("folder", "folder-01", folder_label.into()).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        this.row_menu.open = None;
                        let _ = std::fs::create_dir_all(&home);
                        crate::glass_toast::open(cx, &home);
                        cx.notify();
                    },
                )),
            )
            .child(
                item("export", "upload-04", export_label.into()).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        pick(this, &export);
                        this.open_instance_sheet(export.clone(), glass_sheet::SheetTab::Storage);
                        cx.notify();
                    },
                )),
            )
            .child(
                item("launch", "sliders-horizontal", launch_label.into()).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        pick(this, &launch);
                        this.open_instance_sheet(launch.clone(), glass_sheet::SheetTab::Launch);
                        cx.notify();
                    },
                )),
            )
            .child(
                item("shortcut", "link-01", shortcut_label.into()).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        this.row_menu.open = None;
                        this.toggle_shortcut(shortcut.id.clone(), shortcut.name.clone());
                        cx.notify();
                    },
                )),
            );
        // Horizon's own instance can be removed once another instance exists; none while a game runs.
        let can_delete = (instance.kind != InstanceKind::Default || self.instances.list.len() > 1)
            && !self.game_running()
            && self.starting_client.is_none();
        let gone = instance.id.clone();
        let delete = ui::menu_row("row-menu-delete", "delete-02", delete_label, true, &t);
        let delete = if can_delete {
            delete.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if let Some((_, confirm)) = this.row_menu.open.as_mut().filter(|(_, c)| !*c) {
                    *confirm = true;
                } else {
                    this.row_menu.open = None;
                    this.delete_instance(&gone);
                }
                cx.notify();
            }))
        } else {
            delete.opacity(0.4).cursor_default()
        };
        menu = menu.child(div().mt(px(4.)).child(delete));
        if confirm && instance.kind == InstanceKind::Default {
            menu = menu.child(
                ui::text(12.5, FontWeight::NORMAL, ink::NOTE)
                    .px(px(12.))
                    .pb(px(8.))
                    .line_height(px(18.))
                    .child(crate::instances_page::removal_note(&instance.name)),
            );
        }
        Some(
            deferred(anchored().position(point(px(x), px(y))).child(menu))
                .with_priority(1)
                .into_any_element(),
        )
    }
}
