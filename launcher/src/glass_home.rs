//! Home's head in the glass look (the mockup's `HomeView`, `launcher-views.tsx`): the instance's
//! edition, its icon and name, how long it was played, then Play with its menu, the version, the
//! instance's mods and its folders, and joining a friend on the right. Dark appearance only.
use super::*;
use crate::glass_ui::{self as ui, white};
use gpui::deferred;
use horizon_theme::glass::{fill, ink, radius};

/// Play, the version and the big icons are this tall (`h-14`).
const TALL: f32 = 56.;

const MOD_SCAN_BUSY_LABEL: &str = "Reading the mods";
/// The window width from which Home's head is laid out as the mockup's `xl` (1280 px): Play is
/// wider from it (where the invite code goes is decided by measured widths, [`invite_slot`]).
/// The account page and the theme editor also put their two columns side by side from it.
pub(super) const WIDE: f32 = 1280.;
/// The space between the action bar's buttons, and between its rows when the invite code wraps.
const ACTION_GAP: f32 = 10.;
/// How much wider the folder button grows when its ⋯ shows (36 px and an 8 px margin). The
/// action bar always keeps this room after the folder, so the ⋯ never moves a neighbour or
/// wraps the row under the pointer.
const FOLDER_MORE: f32 = 44.;
/// The widths [`invite_slot`] and the invite placeholder read, recorded by [`live_room`].
const ACTIONS_ROOM: &str = "home-actions";
const ACTION_BUTTONS_ROOM: &str = "home-action-buttons";
const FRIEND_TEXT_ROOM: &str = "friend-code-text";
/// The invite code field's widest, before the Join button's room (the mockup's 340 px with
/// English "Join", whose room is 84 px).
const FRIEND_TEXT_W: f32 = 340. - 84.;
/// The field's narrowest beside the buttons, before the Join button's room: the short
/// placeholder ("Paste an invite code") after the icon. Narrower, it goes under them.
const FRIEND_MIN_TEXT_W: f32 = 196.;
/// The window width from which pages put their head and cards side by side (Overview, Mods,
/// Versions, Settings' About); under it they stack, and Home's tabs drop their icons.
pub(super) const SIDE_BY_SIDE: f32 = 1200.;
/// Under this window width the top bar's tabs tighten and Settings' sections go above the page.
pub(super) const COMPACT: f32 = 1180.;

/// Why Home's version chip carries the Outdated warning treatment.
enum OutdatedChip {
    /// Known earlier Minecraft version (e.g. `"26.3"`).
    Minecraft(String),
    /// Retained listed legacy release without Minecraft metadata in a grouped catalog.
    Legacy,
}

/// The Version menu's state (Home's picker).
#[derive(Default)]
pub(super) struct PickerState {
    pub(super) open: bool,
    pub(super) builds: crate::version_picker::Builds,
}

/// Which of Home's menus is open.
#[derive(Clone, Copy, PartialEq, Default)]
pub(super) enum HomeMenu {
    #[default]
    None,
    Play,
    Folder,
}

impl Launcher {
    /// The head: what Home shows above its tabs. `tag`: the Horizon version it plays (empty for a
    /// Java instance); `prepared`: whether that version's files are ready.
    pub(super) fn glass_home_head(
        &mut self,
        tag: &str,
        prepared: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let java = self.selected_instance().and_then(|i| i.java.clone());
        // Instance settings: the sheet down the right side.
        let settings = |this: &mut Self, cx: &mut Context<Self>| {
            let instance = this.selected_instance().cloned()?;
            // Memory is set only for Java instances.
            let tip = match instance.java {
                Some(_) => "Edit this instance: its name, version, memory and more",
                None => "Edit this instance: its name, icon, version and more",
            };
            Some(
                ui::big_icon(
                    "home-settings",
                    tr("Instance settings"),
                    "pencil-edit-02",
                    &this.theme,
                )
                .tooltip(ui::tip(tr(tip)))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.open_instance_sheet(instance.clone(), glass_sheet::SheetTab::General);
                    cx.notify();
                })),
            )
        };
        // Play, the version, instance settings and the folder (no Mods button: the Installed
        // mods tab right below is open by default). The folder goes last and its row keeps room
        // for its ⋯, so the row is as wide hovered as not, and the room merges into the space
        // before the invite code.
        let folder = self.folder_group(java.is_none(), cx);
        let reserved = if folder.is_some() { FOLDER_MORE } else { 0. };
        let buttons = div()
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(ACTION_GAP))
            .child(self.play_group(tag, prepared || java.is_some(), cx))
            .children(self.version_chip(cx))
            .children(settings(self, cx))
            .children(folder)
            .child(live_room(&self.rooms, ACTION_BUTTONS_ROOM));
        // The invite code stays on the buttons' row while it fits there at its narrowest, and
        // only then goes under them, as wide as the buttons.
        let pad = friend_code_padding_right(tr("Join"));
        let slot = {
            let rooms = self.rooms.borrow();
            invite_slot(
                rooms.get(ACTIONS_ROOM).copied(),
                rooms.get(ACTION_BUTTONS_ROOM).copied(),
                reserved,
                (FRIEND_MIN_TEXT_W + pad, FRIEND_TEXT_W + pad),
                self.window_width >= WIDE,
            )
        };
        let actions = match slot {
            InviteSlot::Beside { .. } => div().flex().items_center().justify_between(),
            InviteSlot::Below { .. } => div().flex().flex_col().items_start(),
        }
        .relative()
        .mt(px(32.))
        .gap(px(ACTION_GAP))
        .child(buttons)
        .child(self.glass_join_friend(tag, slot, cx))
        .child(live_room(&self.rooms, ACTIONS_ROOM));
        div()
            .flex()
            .flex_col()
            .min_w_0()
            .pt(px(64. - crate::glass::CONTENT_INSET))
            .child(motion::enter(
                ElementId::named_usize("home-title", self.switches),
                1,
                self.home_title(cx),
            ))
            .child(motion::enter(
                ElementId::named_usize("home-status", self.switches),
                2,
                self.played_text(cx),
            ))
            .child(motion::enter(
                ElementId::named_usize("home-actions", self.switches),
                3,
                actions,
            ))
            .children(self.prepare_notice(cx).map(|notice| notice.mt(px(12.))))
            .children(self.held_notice(cx).map(|notice| notice.mt(px(12.))))
            .children(
                self.client_error
                    .clone()
                    .map(|error| play_notice(tr(&error).into(), &self.theme).mt(px(12.))),
            )
    }

    /// The edition switch over the rail, in the top bar where Horizon's mark was: Horizon's mark
    /// and the grass block on a segmented control whose lit pill slides to the selected
    /// instance's edition. An instance's edition is chosen when it is made, so the other side
    /// goes to an instance of that edition ([`Self::switch_edition`]).
    pub(super) fn edition_switch(&mut self, cx: &mut Context<Self>) -> Stateful<Div> {
        const ID: &str = "edition-switch";
        let java = self.selected_instance().is_some_and(|i| i.java.is_some());
        let horizon = self.horizon_mark(20.);
        let grass = match self.grass_mark(20.) {
            Some(image) => gpui::img(image)
                .flex_none()
                .size(px(20.))
                .rounded(px(5.))
                .into_any_element(),
            None => div().into_any_element(),
        };
        let origin = ui::PillOrigin::default();
        let mut seg = div()
            .id(ID)
            .relative()
            .flex()
            .flex_none()
            .gap(px(2.))
            .p(px(3.))
            .rounded(px(radius::LARGE))
            .bg(white(0.04))
            .child(ui::pill_origin(&origin));
        for (i, (label, mark)) in [
            ("Horizon: your Horizon instances", horizon),
            ("Java Edition: your Java instances", grass),
        ]
        .into_iter()
        .enumerate()
        {
            let on = (i == 1) == java;
            let label = tr(label);
            let d = div()
                .id(SharedString::from(format!("{ID}-{i}")))
                .relative()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(30.))
                .rounded(px(radius::CONTROL - 1.))
                .child(
                    div()
                        .relative()
                        .opacity(if on { 1. } else { 0.5 })
                        .child(mark),
                )
                .child(ui::pill_probe(ID, i, origin.clone()))
                .tooltip(ui::tip(label));
            let d = if on {
                d
            } else {
                d.cursor_pointer()
                    .hover(|s| s.bg(white(fill::ROW_HOVER)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.switch_edition(i == 1, cx);
                        this.go(Page::Play);
                        cx.notify();
                    }))
            };
            let d = crate::a11y::radio(SharedString::from(format!("{ID}-{i}")), d, label, on);
            seg = seg.child(crate::keyboard(d, &self.theme));
        }
        let pill = ui::sliding_pill(ID, usize::from(java), || {
            div()
                .absolute()
                .top(px(3.))
                .bottom(px(3.))
                .rounded(px(radius::CONTROL - 1.))
                .bg(ui::color(ui::look().accent).opacity(0.2))
        });
        // The pill first, so the marks are drawn over it.
        seg.children(pill)
    }

    /// An edition tab's click: the instance of that edition (`java`) played last, or, with none,
    /// the New instance dialog on Vanilla or Horizon.
    pub(super) fn switch_edition(&mut self, java: bool, cx: &mut Context<Self>) {
        let pick = edition_pick(&self.instances.list, java).cloned();
        match pick {
            Some(instance) => self.select_instance(&instance),
            None => {
                self.open_instance_dialog(None);
                let kind = if java {
                    new_instance::NewKind::Vanilla
                } else {
                    new_instance::NewKind::Horizon
                };
                self.pick_kind(kind, cx);
            }
        }
    }

    /// The instance's icon and its name in Bricolage, 64 px at this width
    /// (`clamp(2.75rem, 5vw, 4rem)`). Clickable to open the edit dialog (fixes #8689).
    fn home_title(&mut self, cx: &mut Context<Self>) -> Div {
        let Some(instance) = self.selected_instance().cloned() else {
            return div();
        };
        let edit = instance.clone();
        let cut = ui::cut(
            cx,
            &self.rooms,
            "home-title",
            &instance.name,
            horizon_theme::glass::DISPLAY_FONT,
            44.,
            FontWeight::SEMIBOLD,
        );
        let whats_new = self.whats_new_link(cx);
        div()
            .mt(px(16.))
            .flex()
            .items_center()
            .gap(px(16.))
            .min_w_0()
            .child(crate::a11y::control(
                "home-instance-icon",
                keyboard(
                    div()
                        .id("home-instance-icon")
                        .cursor_pointer()
                        .hover(|s| s.opacity(0.85))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.open_instance_sheet(edit.clone(), glass_sheet::SheetTab::General);
                            cx.notify();
                        }))
                        .child(self.glass_instance_icon(&instance, 56.)),
                    &self.theme,
                ),
                gpui::Role::Button,
                trf("Edit {name}", &[("name", &instance.name)]),
            ))
            .child(
                div()
                    .id("home-title")
                    .relative()
                    .min_w_0()
                    .truncate()
                    .font_family(horizon_theme::glass::DISPLAY_FONT)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(44.))
                    .line_height(px(48.))
                    .text_color(white(ink::FULL))
                    // A long name is cut at the header's width: the whole of it on hover.
                    .when(cut, |d| d.tooltip(ui::tip(instance.name.clone())))
                    .child(ui::room(&self.rooms, "home-title".into()))
                    .child(instance.name),
            )
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(8.))
                    .children(whats_new),
            )
    }

    /// "· 120 hours across all instances", beside the play time of the one Play starts.
    pub(super) fn total_played_text(&self) -> Option<String> {
        if matches!(
            self.selected_game_state(),
            SelectedGameState::SelectedRunning { .. }
        ) {
            return None;
        }
        let instance = self.selected_instance()?;
        instance.last_played?;
        let time = total_for(instance.played, self.instances.total_played)?;
        let total = trf("{time} across all instances", &[("time", &time)]);
        Some(format!("· {total}"))
    }

    /// "You've played for 41 h 06 min! Last played today.", or how long it has run now; then
    /// the time in all instances and the players counts the launcher knows (not in the mockup).
    fn played_text(&self, cx: &mut Context<Self>) -> Div {
        let running_since = match self.selected_game_state() {
            SelectedGameState::SelectedRunning { since } => Some(since),
            _ => None,
        };
        let line = match (running_since, self.selected_instance()) {
            (Some(since), _) => trf(
                "Playing for {time} now. Have fun!",
                &[("time", &instances::play_time(since.elapsed()))],
            ),
            (None, Some(i)) => match i.last_played {
                Some(when) => trf(
                    "You've played for {time}! Last played {when}.",
                    &[
                        ("time", &played_for(i.played)),
                        ("when", &last_played(when)),
                    ],
                ),
                // Signed out, the button says "Sign in to play": the line says the same.
                // Horizon-free has no sign-in, and its Play prepares and plays (`owner_shown`).
                None if self.owner_shown() == Some(false) => {
                    tr("You haven't played this one yet. Sign in to start.").into()
                }
                None => tr("You haven't played this one yet. Press Play to start.").into(),
            },
            (None, None) => String::new(),
        };
        let total = self.total_played_text();
        let link = |id: &'static str, label: String| {
            div()
                .id(id)
                .cursor_pointer()
                .hover(|s| s.text_color(white(ink::FULL)))
                .child(label)
        };
        let playing = self.playing.map(|count| {
            let label = format!(
                "· {}",
                trf("{count} playing now", &[("count", &thousands(count))])
            );
            let url = telemetry::stats_url(&self.links.website);
            link("playing-now", label).on_click(move |_: &ClickEvent, _, cx| {
                if let Some(url) = &url {
                    cx.open_url(url);
                }
            })
        });
        // The top-bar SMP pill already shows the live count when an official server is configured.
        let official = self
            .official_smp_address()
            .is_none()
            .then_some(self.official_players)
            .flatten()
            .map(|count| {
                link(
                    "official-players",
                    format!(
                        "· {}",
                        trf(
                            "{count} on the official SMP",
                            &[("count", &thousands(count))]
                        )
                    ),
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.go(Page::Servers);
                    cx.notify();
                }))
            });
        // A local unsigned developer base is said as such, with its trust warning.
        let developer = self
            .selected_instance()
            .and_then(|i| self.version_of(i))
            .and_then(|tag| {
                horizon_launcher::developer_install::instance_status(tag, backend::is_prepared(tag))
            });
        // A soft dark scrim keeps the line readable over the brightest sky (a low sun, snow).
        ui::tabular(ui::text(15., FontWeight::NORMAL, ink::STRONG))
            .mt(px(10.))
            .ml(px(-10.))
            .px(px(10.))
            .py(px(6.))
            .rounded(px(radius::CONTROL))
            .bg(gpui::black().opacity(0.28))
            .self_start()
            .flex()
            .flex_wrap()
            .gap(px(4.))
            .child(line)
            .children(total)
            .children(playing)
            .children(official)
            .children(developer.map(|status| div().w_full().text_color(ui::warn()).child(status)))
    }

    /// Play and its ⋯ menu (`PlayGroup`): Stop while the game runs, Update when the launcher's
    /// version has a newer one, the progress while preparing, updating or starting.
    fn play_group(&mut self, tag: &str, ready: bool, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let state = self.selected_game_state();
        if self.picker.builds.busy() && matches!(state, SelectedGameState::Idle) {
            return div()
                .child(ui::quiet("picker-wait", tr("Getting ready…"), TALL, &t).cursor_default());
        }
        let accent = ui::color(self.look.accent);
        let any_game_active = !matches!(state, SelectedGameState::Idle);
        let is_selected_running = matches!(state, SelectedGameState::SelectedRunning { .. });
        let is_selected_starting = matches!(state, SelectedGameState::SelectedStarting);
        let other_game = match state {
            SelectedGameState::OtherRunning { id } => {
                let (name, has_home) = other_game_info(&self.instances.list, id);
                Some((
                    frame::RowPhase::Running,
                    other_game_label(frame::RowPhase::Running, name),
                    !has_home,
                ))
            }
            SelectedGameState::OtherStarting { id } => {
                let (name, has_home) = other_game_info(&self.instances.list, id);
                Some((
                    frame::RowPhase::Starting,
                    other_game_label(frame::RowPhase::Starting, name),
                    !has_home,
                ))
            }
            _ => None,
        };
        let is_quiet_game = is_selected_running || other_game.is_some();
        let other_without_home = other_game.as_ref().is_some_and(|(_, _, no_home)| *no_home);
        let other_is_running = matches!(state, SelectedGameState::OtherRunning { .. });
        let other_is_starting = matches!(state, SelectedGameState::OtherStarting { .. });
        let update = self.home_update(tag).map(|r| r.tag.clone());
        let installing = update
            .as_ref()
            .and_then(|u| self.installing.as_ref().filter(|(t, _)| t == u))
            .map(|(_, p)| *p);
        // The version this instance keeps, downloading since it was made or edited to play it.
        let own = self
            .selected_instance()
            .and_then(|i| i.version.as_ref())
            .and_then(|v| {
                let queued = self
                    .install_queue
                    .iter()
                    .any(|request| request.release.tag == *v);
                let running = self.installing.as_ref().filter(|(t, _)| t == v);
                running.map(|(_, p)| Some(*p)).or(queued.then_some(None))
            });
        let mine = self
            .selected_instance()
            .is_some_and(|i| self.native_for.as_deref() == Some(i.id.as_str()));
        let building = mine && self.native_step.is_some();
        // Native mods that changed since the last build: Play builds them first, one button.
        let mods = self
            .selected_instance()
            .filter(|i| i.java.is_none() && !building);
        // While a switched mod is read again, the button keeps its look; a press waits for it.
        let mod_state = mods.and_then(|i| self.native_state_shown(i, cx));
        let needs_build = matches!(
            mod_state,
            Some(native_status::State::NotBuilt | native_status::State::Outdated)
        );
        let waiting_for_update = update.is_some() && self.update_waits();
        let busy: Option<(SharedString, Option<f32>)> =
            match (installing, self.preparing, is_selected_starting) {
                (Some(p), _, _) => Some((tr("Updating").into(), Some(p))),
                (_, _, _) if own.is_some() => Some((tr("Installing").into(), own.flatten())),
                _ if waiting_for_update => Some((tr("Waiting for another download").into(), None)),
                (_, true, _) => Some((
                    tr("Preparing").into(),
                    home::download_progress().map(|(d, n)| d as f32 / n.max(1) as f32),
                )),
                (_, _, true) => Some((
                    self.play_step
                        .now()
                        .unwrap_or(tr("Starting"))
                        .to_owned()
                        .into(),
                    None,
                )),
                // This instance's mods building (Build and play): the build's overall progress,
                // the same figure as its card.
                _ if building => Some((
                    match self.native_stopping {
                        true => tr("Stopping the build…").into(),
                        false => tr("Building mods").into(),
                    },
                    self.native_progress
                        .and_then(|p| build_mode::percent(Some(p)))
                        .map(|percent| percent as f32 / 100.),
                )),
                _ if wait_for_mod_scan(any_game_active, mods.is_some() && mod_state.is_none())
                    && ready
                    && update.is_none() =>
                {
                    Some((tr(MOD_SCAN_BUSY_LABEL).into(), None))
                }
                // One build at a time: another instance's build first, and this one says whose.
                _ if needs_build && self.native_step.is_some() => Some((
                    trf(
                        "Waiting for {instance}",
                        &[(
                            "instance",
                            self.native_for
                                .as_deref()
                                .and_then(|id| self.instances.list.iter().find(|i| i.id == id))
                                .map_or("", |i| i.name.as_str()),
                        )],
                    )
                    .into(),
                    None,
                )),
                _ => None,
            };
        let open = self.home_menu == HomeMenu::Play;
        // What is drawn on the accent takes its own ink (white on the default violet), in the
        // light look too, where `white` is the page's dark ink; Stop and the other-instance
        // status pill sit on a quiet fill.
        let on_accent = ui::color(self.look.on_accent);
        let glyph = if is_quiet_game && busy.is_none() {
            white(ink::FULL)
        } else {
            on_accent
        };
        let more = div()
            .id("play-more")
            .occlude()
            .absolute()
            .right(px(8.))
            .flex()
            .items_center()
            .justify_center()
            .size(px(40.))
            .rounded(px(radius::CONTROL))
            .cursor_pointer()
            .when(open, |d| d.bg(gpui::black().opacity(0.2)))
            .when(!open, |d| {
                d.child(ui::back_tint(radius::CONTROL, gpui::black().opacity(0.2)))
            })
            .child(ui::icon("more-horizontal", 20., glyph).relative())
            .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                cx.stop_propagation();
                if !this.closed_by_this_press(event) {
                    this.home_menu = match this.home_menu {
                        HomeMenu::Play => HomeMenu::None,
                        _ => HomeMenu::Play,
                    };
                }
                cx.notify();
            }));
        let more = crate::a11y::control(
            "play-more",
            more,
            gpui::Role::Button,
            tr("More play options"),
        );
        // A build under way, a start's pre-launch command (for this instance, or for a starting
        // game with no Home view of its own), or a running game with no Home view of its own (a
        // ported/registry modpack) can be stopped here.
        let stop_pre_launch = (is_selected_starting || (other_is_starting && other_without_home))
            && self.pre_launch_stoppable();
        let stop_other = other_is_running && other_without_home && busy.is_none();
        let prepare_stop = prepare_stop(
            self.prepare_job.is_some(),
            installing,
            own,
            waiting_for_update || building || stop_pre_launch,
        );
        let stop_prepare = prepare_stop == Some(PrepareStop::Inline);
        let more = if building || stop_pre_launch || stop_other || stop_prepare {
            let label = if building {
                tr("Stop the build")
            } else if stop_prepare {
                tr("Cancel preparation")
            } else {
                tr("Stop")
            };
            let cancel = div()
                .id("play-cancel")
                .occlude()
                .absolute()
                .right(px(8.))
                .flex()
                .items_center()
                .justify_center()
                .size(px(40.))
                .rounded(px(radius::CONTROL))
                .cursor_pointer()
                .hover(|s| s.bg(gpui::black().opacity(0.2)))
                .child(ui::icon("stop", 18., glyph))
                .tooltip(ui::tip(label))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    if building {
                        // A second press while it stops would only stop it again.
                        if !this.native_stopping {
                            this.stop_native_build();
                        }
                    } else if stop_prepare {
                        this.cancel_preparation();
                    } else if stop_pre_launch {
                        this.stop_pre_launch();
                    } else {
                        this.stop_selected();
                    }
                    cx.notify();
                }));
            crate::a11y::control("play-cancel", cancel, gpui::Role::Button, label)
        } else {
            more
        };
        let base = div()
            .relative()
            .flex()
            .items_center()
            .flex_none()
            // At least the mockup's width, wider when the label needs it ("Prepare & play",
            // "Sign in to play", a long translation).
            .min_w(px(if self.window_width >= WIDE {
                200.
            } else {
                160.
            }))
            .h(px(TALL))
            .cut_straight()
            .rounded(px(radius::LARGE));
        let body = |label: SharedString, icon: &'static str| {
            div()
                .flex()
                .flex_1()
                .h_full()
                .items_center()
                .justify_center()
                .gap(px(10.))
                .pl(px(20.))
                .pr(px(52.))
                .whitespace_nowrap()
                .font_family(horizon_theme::glass::FONT)
                .text_size(px(18.))
                .font_weight(FontWeight::SEMIBOLD)
                // The glyph leans into the press while the pointer is on Play, and eases back
                // when it leaves.
                .child(crate::hover_move(
                    &SharedString::from("play"),
                    div()
                        .id("play-glyph")
                        .flex()
                        .flex_none()
                        .child(ui::icon(icon, 20., glyph)),
                    |d, t| d.left(px(3. * t)),
                ))
                .child(label)
        };
        let busy_none = busy.is_none();
        let group = match busy {
            Some((label, progress)) => base
                .bg(accent.opacity(0.35))
                .child(ui::filled(radius::LARGE, progress.unwrap_or(0.), accent))
                .child(
                    ui::tabular(div())
                        .relative()
                        .flex()
                        .flex_1()
                        .justify_center()
                        .pl(px(16.))
                        .pr(px(48.))
                        .whitespace_nowrap()
                        .text_color(on_accent)
                        .font_family(horizon_theme::glass::FONT)
                        .text_size(px(16.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(play_busy_caption(&label, progress)),
                ),
            None if is_selected_running => base.bg(white(0.14)).child(keyboard_home_inside(
                body(tr("Stop").into(), "stop")
                    .id("play")
                    .rounded(px(radius::LARGE))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.stop_selected();
                        cx.notify();
                    })),
                glyph,
            )),
            None if other_game.is_some() => {
                let (phase, label, _) = other_game.unwrap();
                let dot_tone = match phase {
                    frame::RowPhase::Running => ui::Tone::Live,
                    frame::RowPhase::Starting => ui::Tone::Busy,
                };
                base.max_w(px(if self.window_width >= WIDE {
                    280.
                } else {
                    260.
                }))
                .bg(white(0.14))
                .text_color(white(ink::FULL))
                .child(
                    div()
                        .id("play")
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .items_center()
                        .justify_center()
                        .gap(px(10.))
                        .pl(px(18.))
                        .pr(px(52.))
                        .font_family(horizon_theme::glass::FONT)
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .cursor_default()
                        .tooltip(ui::tip(label.clone()))
                        .child(ui::dot(dot_tone))
                        .child(div().min_w_0().truncate().child(label)),
                )
            }
            None => {
                let owner = if horizon_launcher::developer_offline::selected() {
                    Some(true)
                } else {
                    self.owner
                };
                // `HORIZON_LAUNCHER_PREVIEW_OWNER=1`: Play as for an owner with the game's files
                // ready, to drive Build and play in debug builds without a sign-in.
                let preview = cfg!(debug_assertions)
                    && std::env::var_os("HORIZON_LAUNCHER_PREVIEW_OWNER").is_some_and(|v| v == "1");
                let (ready, owner) = if preview {
                    (true, Some(true))
                } else {
                    (ready, owner)
                };
                let press = play_press(ready, owner, self.pending_build_import.is_some());
                let build_first =
                    needs_build && update.is_none() && matches!(press, PlayPress::Play);
                let (label, icon) = match &update {
                    Some(_) => (tr("Update"), "download-04"),
                    None if build_first => (tr("Build and play"), "hammer"),
                    None => (tr(play_label(press, owner)), "play"),
                };
                let main = crate::track_hover(
                    body(label.into(), icon).id("play").cursor_pointer(),
                    SharedString::from("play"),
                );
                let main = match (&update, press) {
                    (None, PlayPress::Play) if build_first => {
                        main.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            if this.native_state_pending(cx) {
                                return;
                            }
                            if this.play_blocked_by_migration() {
                                cx.notify();
                                return;
                            }
                            this.play_after_build = this.selected_instance().map(|i| i.id.clone());
                            if this.settings.native_mods_allowed_at.is_some() {
                                this.build_native();
                            } else {
                                this.request_native_build_consent();
                            }
                            cx.notify();
                        }))
                    }
                    (Some(_), _) => main.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.install_update();
                        cx.notify();
                    })),
                    (None, PlayPress::Play) => {
                        main.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            if this.native_state_pending(cx) {
                                return;
                            }
                            this.picker.open = false;
                            this.play();
                            cx.notify();
                        }))
                    }
                    (None, PlayPress::PrepareThenPlay) => {
                        main.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.picker.open = false;
                            this.prepare_and_play();
                            cx.notify();
                        }))
                    }
                    // No account here owns the game: the button says "Sign in to play", so a
                    // press signs in, as the top bar's Sign in with Microsoft does.
                    // Horizon-free never gets here: `play_press` prepares instead.
                    (None, PlayPress::Nothing) if owner == Some(false) => {
                        main.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.picker.open = false;
                            this.sign_in_to_play();
                            cx.notify();
                        }))
                    }
                    (None, PlayPress::Nothing) => main.opacity(0.5).cursor_default(),
                };
                // The gradient's far end leans away from the label's ink (deeper under white
                // ink, lighter under dark ink), so the label and the menu dots on that end
                // keep their contrast across the whole button.
                let (accent_hex, ink) = (self.look.accent, self.look.on_accent);
                let far = if horizon_theme::contrast(ink, 0x000000)
                    > horizon_theme::contrast(ink, 0xffffff)
                {
                    horizon_theme::glass::mix_oklab(accent_hex, 0x000000, 0.75)
                } else {
                    ui::accent2()
                };
                base.bg(ui::grad(135., accent, ui::color(far)))
                    .shadow(ui::glows(vec![gpui::BoxShadow {
                        color: accent.opacity(0.7),
                        offset: gpui::point(px(0.), px(6.)),
                        blur_radius: px(22.),
                        spread_radius: px(-8.),
                        inset: false,
                    }]))
                    .text_color(on_accent)
                    .child(keyboard_home_inside(
                        main.rounded(px(radius::LARGE)),
                        on_accent,
                    ))
                    .child(ui::sheen(&SharedString::from("play"), radius::LARGE))
            }
        };
        // Ready to play: the accent's glow comes up under the pointer, a press dims it.
        let primary = !any_game_active && busy_none;
        let soft = ui::color(self.look.accent_soft);
        let group = group.id("play-group").when(primary, |d| {
            d.hover(move |s| {
                s.shadow(ui::glows(vec![
                    gpui::BoxShadow {
                        color: accent.opacity(0.95),
                        offset: gpui::point(px(0.), px(12.)),
                        blur_radius: px(34.),
                        spread_radius: px(-8.),
                        inset: false,
                    },
                    gpui::BoxShadow {
                        color: soft.opacity(0.5),
                        offset: gpui::point(px(0.), px(0.)),
                        blur_radius: px(0.),
                        spread_radius: px(1.),
                        inset: false,
                    },
                ]))
            })
            .active(|s| s.opacity(0.92).shadow(Vec::new()))
        });
        // Play and its menu are each pressed on their own, so each takes the focus; the group,
        // which presses nothing, doesn't.
        let more = keyboard(more, &t);
        let mut wrap = div().relative().child(group.child(more));
        // Don't attach the preparation's Stop to an unrelated download's
        // progress, or replace a build's own Stop.
        if prepare_stop == Some(PrepareStop::Separate) {
            let cancel = hero_button("cancel-prepare", "stop", tr("Cancel preparation").into())
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.cancel_preparation();
                    cx.notify();
                }));
            wrap = wrap
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(keyboard(cancel, &t));
        }
        // The menu eases in as it opens and back out as it closes ([`motion::toward`]).
        let menu_in = motion::toward("play-menu", open, motion::POP);
        if open || menu_in > 0. {
            let locked = any_game_active || !busy_none || self.pending_build_import.is_some();
            let mut items: Vec<(&'static str, SharedString, String, bool, PlayItem)> = Vec::new();
            if !tag.is_empty() {
                let version = backend::game_version(tag);
                items.push((
                    "play-prepare",
                    tr(if backend::is_prepared(tag) {
                        "Prepare again"
                    } else {
                        "Prepare"
                    })
                    .into(),
                    trf(
                        "Read {version}'s files from your own copy",
                        &[("version", &version)],
                    ),
                    locked,
                    PlayItem::Prepare,
                ));
            }
            if update.is_some() {
                items.push((
                    "play-skip",
                    tr("Play without updating").into(),
                    trf(
                        "Stay on {version}",
                        &[("version", &self.version_label(tag))],
                    ),
                    locked || !ready,
                    PlayItem::Play,
                ));
            }
            let id = self
                .selected_instance()
                .map(|i| (i.id.clone(), i.name.clone()));
            if let Some((id, _)) = &id {
                let has = self.has_shortcut(id);
                items.push((
                    "play-shortcut",
                    tr(if has {
                        "Remove the desktop shortcut"
                    } else {
                        "Create a desktop shortcut"
                    })
                    .into(),
                    tr("Starts this instance in one click").into(),
                    false,
                    PlayItem::Shortcut,
                ));
                items.push((
                    "play-command",
                    tr("Copy the launch command").into(),
                    launch_command(id),
                    false,
                    PlayItem::Command,
                ));
            }
            let mut menu = ui::popover(290.)
                .id("play-menu")
                .occlude()
                .on_mouse_down_out(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.home_menu = HomeMenu::None;
                    this.menu_closed_at = Some(event.position);
                    cx.notify();
                }));
            for (key, label, note, locked, what) in items {
                let id = id.clone();
                let item = ui::menu_item(key, label, note, locked, &t);
                menu = menu.child(if locked {
                    item
                } else {
                    item.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        // Easing out, the menu is already closed: a key that reaches an item
                        // (Enter again on the focused one) does nothing.
                        if this.home_menu != HomeMenu::Play {
                            return;
                        }
                        this.home_menu = HomeMenu::None;
                        match what {
                            PlayItem::Prepare => this.prepare(backend::MinecraftFrom::Install),
                            PlayItem::Play => this.play(),
                            PlayItem::Shortcut => {
                                if let Some((id, name)) = id.clone() {
                                    this.toggle_shortcut(id, name);
                                }
                            }
                            PlayItem::Command => {
                                if let Some((id, _)) = &id {
                                    copy_to_clipboard(
                                        cx,
                                        gpui::ClipboardItem::new_string(launch_command(id)),
                                    );
                                }
                            }
                        }
                        cx.notify();
                    }))
                });
            }
            let p = menu_in;
            wrap = wrap.child(
                deferred(
                    div()
                        .absolute()
                        .top(px(TALL + 8. - motion::POP_RISE * (1. - p)))
                        .left_0()
                        .opacity(p.clamp(0., 1.))
                        .child(menu)
                        // Easing out, it is already closed: a cover takes its presses.
                        .when(!open, |d| {
                            d.child(div().absolute().top_0().left_0().size_full().occlude())
                        }),
                )
                .with_priority(1),
            );
        }
        wrap
    }

    /// "What's new" beside the version button: the Versions page with the played build's notes
    /// open.
    fn whats_new_link(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let tag = self.whats_new_tag()?;
        Some(
            hero_button("home-whats-new", "sparkles", tr("What's new").into()).on_click(
                cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.whats_new_open = Some(std::iter::once(tag.clone()).collect());
                    this.go(Page::Versions);
                    cx.notify();
                }),
            ),
        )
    }

    /// A Horizon instance's Minecraft version label (`"26.4 · Latest"` or `"26.3 · Dec 13"`) and,
    /// when it plays an outdated build (an earlier Minecraft version or a listed legacy untagged
    /// release in a grouped catalog), the warning reason.
    fn minecraft_chip(
        &self,
        instance: &horizon_launcher::instances::Instance,
    ) -> Option<(String, Option<OutdatedChip>)> {
        if instance.java.is_some() {
            return None;
        }
        let Load::Ready(releases) = &self.releases else {
            return None;
        };
        let newest = releases
            .iter()
            .find(|r| r.nightly.is_some() && !r.prerelease);
        let tag = instance
            .version
            .as_deref()
            .or_else(|| self.version_of(instance).map(String::as_str))
            .or_else(|| newest.map(|r| r.tag.as_str()))?;
        let grouped = horizon_launcher::version_groups::groups(releases);
        let build = releases.iter().find(|r| r.tag == tag);
        if let Some(minecraft) = self.minecraft_of_tag(tag) {
            let when = match build {
                Some(build) if newest.is_some_and(|n| n.tag == build.tag) => {
                    tr("Latest").to_string()
                }
                Some(build) => glass_versions::published(&build.date, ""),
                None => horizon_launcher::nightly::published(tag)
                    .map(|(date, _)| glass_versions::published(&date, ""))
                    .unwrap_or_else(|| self.version_label(tag)),
            };
            let outdated = grouped
                .as_ref()
                .filter(|g| g.current.minecraft != minecraft)
                .map(|_| OutdatedChip::Minecraft(minecraft.to_owned()));
            return Some((format!("{minecraft} · {when}"), outdated));
        }
        if grouped.is_some() && build.is_some() {
            return Some((self.sheet_version(instance), Some(OutdatedChip::Legacy)));
        }
        None
    }

    /// What the instance plays, beside Play: "26.4 · Latest", "26.3 · Dec 6" (the Minecraft version
    /// and, unless it is the newest build, the day its build came out), else "Latest version",
    /// "Nov 11 update" or "26.3 · Fabric 0.17". When pinned to an outdated Minecraft version, styles
    /// the button with a clear warning accent and an `Outdated` badge so players never forget.
    fn version_chip(&self, cx: &mut Context<Self>) -> Option<Div> {
        let instance = self.selected_instance()?.clone();
        let (label, outdated_chip) = match self.minecraft_chip(&instance) {
            Some((label, outdated)) => (label, outdated),
            None => (self.sheet_version(&instance), None),
        };
        let button = if let Some(outdated_reason) = outdated_chip {
            let warning = tr("Outdated · Unsupported");
            let action = tr("Choose a version");
            let tip = match outdated_reason {
                OutdatedChip::Minecraft(mc_ver) => format!(
                    "{} — {warning} — {action}",
                    trf("Minecraft {version}", &[("version", &mc_ver)]),
                ),
                OutdatedChip::Legacy => format!("{warning} — {action}"),
            };
            let id = SharedString::from("home-version");
            let label_name = label.clone();
            let warn = ui::warn();
            let danger = ui::danger();
            crate::a11y::control(
                id.clone(),
                track_hover(
                    div()
                        .id(id.clone())
                        .relative()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(9.))
                        .h(px(TALL))
                        .pl(px(14.))
                        .pr(px(14.))
                        .rounded(px(radius::CONTROL))
                        .cut_straight()
                        .bg(danger.opacity(0.20))
                        .border_1()
                        .border_color(warn.opacity(0.85))
                        .cursor_pointer()
                        .font_family(horizon_theme::glass::FONT)
                        .text_size(px(14.))
                        .line_height(px(20.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(white(ink::FULL))
                        .active(|s| s.bg(danger.opacity(0.30)))
                        .shadow(ui::glows(vec![
                            gpui::BoxShadow {
                                color: warn.opacity(0.22),
                                offset: gpui::point(px(0.), px(1.)),
                                blur_radius: px(0.),
                                spread_radius: px(0.),
                                inset: true,
                            },
                            gpui::BoxShadow {
                                color: warn.opacity(0.42),
                                offset: gpui::point(px(0.), px(4.)),
                                blur_radius: px(18.),
                                spread_radius: px(-6.),
                                inset: false,
                            },
                        ]))
                        .child(ui::hover_edge(&id, radius::CONTROL, 0.06))
                        .child(ui::sheen(&id, radius::CONTROL))
                        .child(ui::icon("information-circle", 18., warn).relative())
                        .child(div().relative().child(label))
                        .child(div().relative().child(glass_versions::outdated_tag()))
                        .tooltip(ui::tip(tip)),
                    id,
                ),
                gpui::Role::Button,
                label_name,
            )
        } else {
            // Picking the Minecraft version matters now (#23669): an accent edge with a soft glow,
            // and Play's sheen under the pointer, so it reads as the next thing to look at after Play.
            let accent = ui::color(self.look.accent);
            hero_button("home-version", "package-01", label.into())
                .h(px(TALL))
                .cut_straight()
                .border_color(accent.opacity(0.8))
                .shadow(ui::glows(vec![
                    gpui::BoxShadow {
                        color: white(0.14),
                        offset: gpui::point(px(0.), px(1.)),
                        blur_radius: px(0.),
                        spread_radius: px(0.),
                        inset: true,
                    },
                    gpui::BoxShadow {
                        color: accent.opacity(0.35),
                        offset: gpui::point(px(0.), px(4.)),
                        blur_radius: px(18.),
                        spread_radius: px(-6.),
                        inset: false,
                    },
                ]))
                .child(ui::sheen(
                    &SharedString::from("home-version"),
                    radius::CONTROL,
                ))
                .tooltip(ui::tip(tr("Choose a version")))
        };
        let trigger = button.on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
            if instance.java.is_some() {
                this.open_instance_sheet(instance.clone(), glass_sheet::SheetTab::Installation);
            } else if !this.closed_by_this_press(event) {
                this.picker.open = !this.picker.open;
            }
            cx.notify();
        }));
        Some(
            div()
                .relative()
                .flex_none()
                .child(trigger)
                .children(self.version_menu(TALL, cx)),
        )
    }

    /// The folder button and its ⋯ (`FolderGroup`), which shows under the pointer or while its
    /// menu is open: the instance's folder, its screenshots, and (Horizon) the Minecraft folder.
    fn folder_group(&self, horizon: bool, cx: &mut Context<Self>) -> Option<Div> {
        let t = self.theme;
        let instance = self.selected_instance()?;
        let home = instance.home.clone();
        let open = self.home_menu == HomeMenu::Folder;
        let opener = home.clone();
        // The ⋯ slides open and fades in under the pointer, and back out when it leaves; a quick
        // pass turns back from however far it got ([`motion::toward`]).
        let shown = motion::toward(
            "folder-more",
            open || self.folder_hovered,
            horizon_theme::MOVE,
        );
        let more = div()
            .id("folder-more")
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .cut_straight()
            .h(px(40.))
            .w(px(36. * shown))
            .mr(px(8. * shown))
            .opacity(shown)
            .rounded(px(radius::CONTROL))
            .cursor_pointer()
            .when(open, |d| d.bg(white(fill::SELECTED)))
            .when(!open, |d| {
                d.child(ui::back_tint(radius::CONTROL, white(fill::SELECTED)))
            })
            .child(ui::icon("more-horizontal", 20., white(ink::STRONG)).relative())
            .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                if !this.closed_by_this_press(event) {
                    this.home_menu = match this.home_menu {
                        HomeMenu::Folder => HomeMenu::None,
                        _ => HomeMenu::Folder,
                    };
                }
                cx.notify();
            }));
        let more = crate::a11y::control(
            "folder-more",
            more,
            gpui::Role::Button,
            tr("More folder options"),
        );
        let group = div()
            .id("folder-group")
            .relative()
            .flex()
            .items_center()
            .h(px(TALL))
            .rounded(px(radius::LARGE))
            .bg(white(fill::BUTTON))
            .child(ui::back_edge(radius::LARGE, 0.05))
            .child(crate::a11y::control(
                "home-folder",
                keyboard(
                    div()
                        .id("home-folder")
                        .relative()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(TALL - 2.))
                        .cursor_pointer()
                        .active(|s| s.bg(white(0.1)))
                        .child(ui::icon("folder-01", 21., white(ink::STRONG)))
                        .tooltip(ui::tip(tr("Open this instance's folder")))
                        .on_click(move |_, _, cx| {
                            let _ = std::fs::create_dir_all(&opener);
                            crate::glass_toast::open(cx, &opener);
                        }),
                    &t,
                ),
                gpui::Role::Button,
                tr("Open this instance's folder"),
            ))
            .when(shown > 0., |d| d.child(more))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                this.folder_hovered = *hovered;
                cx.notify();
            }));
        // As wide with the ⋯ as without (the button and [`FOLDER_MORE`]), so it never moves a
        // neighbour; the group itself takes only what it shows.
        let mut wrap = div()
            .relative()
            .flex()
            .flex_none()
            .w(px(TALL - 2. + FOLDER_MORE))
            .child(keyboard(group, &t));
        // The menu eases in as it opens and back out as it closes ([`motion::toward`]).
        let menu_in = motion::toward("folder-menu", open, motion::POP);
        if open || menu_in > 0. {
            let shots = home.join("screenshots");
            let count = std::fs::read_dir(&shots).map_or(0, |d| d.count());
            let mut items = vec![
                (
                    "folder-instance",
                    tr("Open the instance folder"),
                    short(&home),
                    Some(home.clone()),
                ),
                (
                    "folder-shots",
                    tr("Open the screenshots folder"),
                    if count == 1 {
                        tr("1 screenshot").into()
                    } else {
                        trf("{count} screenshots", &[("count", &count.to_string())])
                    },
                    Some(shots),
                ),
            ];
            if horizon {
                items.push((
                    "folder-minecraft",
                    tr("Choose the Minecraft folder"),
                    self.settings
                        .minecraft_dir
                        .as_deref()
                        .map_or_else(|| tr("Not found").into(), short),
                    None,
                ));
            }
            let mut menu = ui::popover(290.)
                .id("folder-menu")
                .occlude()
                .on_mouse_down_out(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.home_menu = HomeMenu::None;
                    this.menu_closed_at = Some(event.position);
                    cx.notify();
                }));
            for (key, label, note, path) in items {
                menu = menu.child(ui::menu_item(key, label.into(), note, false, &t).on_click(
                    cx.listener(move |this, _: &ClickEvent, _, cx| {
                        // Easing out, the menu is already closed: a key that reaches an item
                        // (Enter again on the focused one) does nothing.
                        if this.home_menu != HomeMenu::Folder {
                            return;
                        }
                        this.home_menu = HomeMenu::None;
                        match &path {
                            Some(p) => {
                                let _ = std::fs::create_dir_all(p);
                                crate::glass_toast::open(cx, p);
                            }
                            None => this.choose_folder(cx),
                        }
                        cx.notify();
                    }),
                ));
            }
            let edit = instance.clone();
            let note = trf("Edit {name}", &[("name", &instance.name)]);
            menu = menu.child(
                ui::menu_item(
                    "folder-edit-instance",
                    tr("Edit instance").into(),
                    note,
                    false,
                    &t,
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if this.home_menu != HomeMenu::Folder {
                        return;
                    }
                    this.home_menu = HomeMenu::None;
                    this.open_instance_sheet(edit.clone(), glass_sheet::SheetTab::General);
                    cx.notify();
                })),
            );
            let p = menu_in;
            wrap = wrap.child(
                deferred(
                    div()
                        .absolute()
                        .top(px(TALL + 8. - motion::POP_RISE * (1. - p)))
                        .left_0()
                        .opacity(p.clamp(0., 1.))
                        .child(menu)
                        // Easing out, it is already closed: a cover takes its presses.
                        .when(!open, |d| {
                            d.child(div().absolute().top_0().left_0().size_full().occlude())
                        }),
                )
                .with_priority(1),
            );
        }
        Some(wrap)
    }

    /// The invite code field (`JoinFriend`), sized by `slot`: beside the buttons it takes what
    /// their row leaves up to the mockup's 340 px, under them it is as wide as they are. The
    /// placeholder is the full one whenever it fits, else the shorter one. The icon inside on
    /// the left, Join inside on the right.
    fn glass_join_friend(&self, tag: &str, slot: InviteSlot, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let focused = self.friend_focused;
        let join_label = tr("Join");
        let pr = friend_code_padding_right(join_label);
        let short = ui::cut(
            cx,
            &self.rooms,
            FRIEND_TEXT_ROOM,
            tr("Paste a friend's invite code"),
            horizon_theme::glass::FONT,
            14.,
            FontWeight::NORMAL,
        );
        let field = div()
            .id("friend-code")
            .track_focus(&self.friend_focus)
            .child(crate::pad_nav::field(&self.friend_focus))
            .flex()
            .items_center()
            .size_full()
            .pl(px(48.))
            .pr(px(pr))
            .rounded(px(radius::LARGE))
            .bg(white(if focused { 0.09 } else { 0.06 }))
            .relative()
            .child(ui::back_edge(radius::LARGE, 0.))
            .font_family(horizon_theme::glass::FONT)
            .text_size(px(14.))
            .text_color(white(ink::FULL))
            .cursor_text()
            .cut_straight()
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .child(live_room(&self.rooms, FRIEND_TEXT_ROOM))
                    .child(line_edit::content(
                        &self.friend_code,
                        &t,
                        focused,
                        false,
                        false,
                        if short {
                            "Paste an invite code"
                        } else {
                            "Paste a friend's invite code"
                        },
                    )),
            )
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                window.focus(&this.friend_focus, cx);
                cx.notify();
            }))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                match line_edit::handle(&mut this.friend_code, ev, cx) {
                    line_edit::Key::Pass => return,
                    line_edit::Key::Enter => this.join_friend(),
                    line_edit::Key::Escape => window.blur(cx),
                    _ => {}
                }
                cx.stop_propagation();
                cx.notify();
            }));
        let field = crate::a11y::text_input(
            "friend-code",
            field,
            tr("Paste an invite code"),
            self.friend_code.text().to_string(),
        );
        let field = line_edit::mouse(field, cx, |this| &mut this.friend_code);
        let valid = horizon_friends::invite::parse(self.friend_code.text()).is_some();
        let can = valid && (tag.is_empty() || self.can_start(tag));
        let join = ui::quiet("join-friend", join_label, 40., &t);
        let join = if can {
            join.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.join_friend();
                cx.notify();
            }))
        } else {
            join.opacity(0.4).cursor_default()
        };
        div()
            .relative()
            .map(|d| match slot {
                InviteSlot::Beside { min, max } => d.flex_1().min_w(px(min)).max_w(px(max)),
                InviteSlot::Below { width } => d.flex_none().w(px(width)).max_w_full(),
            })
            .h(px(TALL))
            .child(field)
            .child(
                div()
                    .absolute()
                    .left(px(16.))
                    .top(px((TALL - 19.) / 2.))
                    .child(ui::icon("user-add-01", 19., white(ink::NOTE))),
            )
            .child(div().absolute().right(px(8.)).top(px(8.)).child(join))
    }
}

pub(super) fn play_notice(message: String, t: &Theme) -> Div {
    let copied = message.clone();
    crate::glass::plate(radius::PANEL)
        .flex()
        .flex_col()
        .gap(px(12.))
        .p(px(16.))
        .child(
            div()
                .flex()
                .items_start()
                .gap(px(10.))
                .child(ui::icon("information-circle", 18., ui::danger()))
                .child(
                    ui::text(14., FontWeight::NORMAL, ink::FULL)
                        .flex_1()
                        .min_w_0()
                        .debug_selector(|| "home-play-notice-message".into())
                        .child(message),
                ),
        )
        .child(
            div().flex().child(
                ui::button(
                    notice_copy_id(&copied).into(),
                    tr("Copy error").to_string().into(),
                    crate::Kind::Ghost,
                    t,
                )
                .debug_selector(|| "home-play-notice-copy".into())
                .on_click(move |_, _, cx| {
                    copy_to_clipboard(cx, gpui::ClipboardItem::new_string(copied.clone()));
                }),
            ),
        )
}

/// Right padding for the invite code text field. In English ("Join"), the button is ~58 px wide,
/// so 84 px leaves a clean margin from the button placed at right: 8 px. In locales with longer
/// labels (French "Rejoindre", German "Beitreten", Ukrainian "Приєднатися"), the button is wider;
/// expand the field's padding so the button never overlaps the entered text or placeholder (#9507).
fn friend_code_padding_right(join_label: &str) -> f32 {
    let btn_width = 28. + (join_label.chars().count() as f32 * 8.5).max(30.);
    (8. + btn_width + 12.).max(84.)
}

/// Where Home's invite code field goes on the action bar, and how wide it is.
#[derive(Clone, Copy, Debug, PartialEq)]
enum InviteSlot {
    /// On the buttons' row, at the right: what the row leaves, from `min` up to `max`.
    Beside { min: f32, max: f32 },
    /// Under the buttons, `width` wide.
    Below { width: f32 },
}

/// Where the invite code field goes. `room`: the action bar's width; `buttons`: its buttons'
/// row, with `reserved` of it kept for the folder's ⋯ (both as laid out on the last frame, none
/// before the first); `field`: the field's narrowest and widest. Beside the buttons whenever it
/// fits there at its narrowest, else under them, as wide as the buttons show (at least its
/// narrowest, at most the bar). Before the first frame, `wide` (the window is at least
/// [`WIDE`]) guesses.
fn invite_slot(
    room: Option<f32>,
    buttons: Option<f32>,
    reserved: f32,
    (min, max): (f32, f32),
    wide: bool,
) -> InviteSlot {
    match (room, buttons) {
        (Some(room), Some(buttons)) if buttons + ACTION_GAP + min <= room + 0.5 => {
            InviteSlot::Beside { min, max }
        }
        (Some(room), Some(buttons)) => InviteSlot::Below {
            width: (buttons - reserved).max(min).min(room),
        },
        _ if wide => InviteSlot::Beside { min, max },
        _ => InviteSlot::Below { width: max },
    }
}

/// Fills its (relative) parent and records the parent's laid-out width in `rooms` under `key`,
/// as [`ui::room`] does, and asks for one more frame when that width changed: what reads it lays
/// out by it, so a resize settles on the next frame rather than whenever something else redraws.
fn live_room(rooms: &ui::Rooms, key: &'static str) -> impl IntoElement {
    let rooms = rooms.clone();
    gpui::canvas(
        move |bounds, window, _| {
            let width = f32::from(bounds.size.width);
            let before = rooms.borrow_mut().insert(key.into(), width);
            if before.is_none_or(|before| (before - width).abs() > 0.5) {
                window.request_animation_frame();
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// The instance of one edition (`java`) an edition tab goes to: of those the player can select,
/// the one played last; among never played ones, the first listed.
/// One of the two buttons at the hero title's right: 40 px glass with an 18 px icon and its
/// label, the icons in one stroke and ink so the pair reads as one.
fn hero_button(id: &'static str, icon: &'static str, label: SharedString) -> Stateful<Div> {
    let id = SharedString::from(id);
    let group = SharedString::from(format!("{id}-group"));
    let a11y_id = id.clone();
    let name = label.clone();
    crate::a11y::control(
        a11y_id,
        track_hover(
            div()
                .id(id.clone())
                .group(group.clone())
                .relative()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.))
                .h(px(40.))
                .pl(px(14.))
                .pr(px(16.))
                .rounded(px(radius::CONTROL))
                .bg(white(fill::BUTTON))
                .cursor_pointer()
                .font_family(horizon_theme::glass::FONT)
                .text_size(px(14.))
                .line_height(px(20.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(white(ink::BODY))
                .hover(|s| s.text_color(white(ink::FULL)))
                .active(|s| s.bg(white(0.18)))
                .child(ui::hover_edge(&id, radius::CONTROL, 0.06))
                .child(
                    ui::icon(icon, 18., white(ink::STRONG))
                        .group_hover(group, |s| s.text_color(white(ink::FULL)))
                        .relative(),
                )
                .child(div().relative().child(label)),
            id,
        ),
        gpui::Role::Button,
        name,
    )
}

fn edition_pick(
    list: &[horizon_launcher::instances::Instance],
    java: bool,
) -> Option<&horizon_launcher::instances::Instance> {
    use horizon_launcher::instances::Kind;
    list.iter()
        .filter(|i| matches!(i.kind, Kind::Default | Kind::Own) && i.java.is_some() == java)
        .rev()
        .max_by_key(|i| i.last_played)
}

/// How long an instance was played, as the mockup writes it: "41 hours", "1 hour", "25 min".
fn played_for(played: Duration) -> String {
    match played.as_secs() / 60 {
        0 => tr("under a minute").into(),
        m @ 1..=59 => trf("{count} min", &[("count", &m.to_string())]),
        60..=119 => tr("1 hour").into(),
        m => trf("{count} hours", &[("count", &(m / 60).to_string())]),
    }
}

/// How long all instances were played together, when that reads as more than this one's time.
fn total_for(played: Duration, total: Duration) -> Option<String> {
    let time = played_for(total);
    (total > played && time != played_for(played)).then_some(time)
}

/// When something was last played, as the mockup writes it: "just now", "25 min ago", "2 hours
/// ago" within a day, then "yesterday", then the day ("Oct 31").
pub(super) fn last_played(when: std::time::SystemTime) -> String {
    let local: chrono::DateTime<chrono::Local> = when.into();
    since(
        std::time::SystemTime::now()
            .duration_since(when)
            .unwrap_or_default(),
        (chrono::Local::now().date_naive() - local.date_naive()).num_days(),
        &local.format("%Y-%m-%d").to_string(),
    )
}

/// [`last_played`] from how long ago it was, how many calendar days back, and its date.
fn since(ago: Duration, days: i64, date: &str) -> String {
    match ago.as_secs() / 60 {
        0 => tr("just now").into(),
        m @ 1..=59 => trf("{count} min ago", &[("count", &m.to_string())]),
        60..=119 => tr("1 hour ago").into(),
        m if m < 24 * 60 => trf("{count} hours ago", &[("count", &(m / 60).to_string())]),
        _ if days <= 1 => tr("yesterday").into(),
        _ => glass_versions::published(date, ""),
    }
}

/// What a Play menu row does.
#[derive(Clone, Copy)]
enum PlayItem {
    Prepare,
    Play,
    Shortcut,
    Command,
}

/// The command that plays instance `id` without the window, as its desktop shortcut runs it.
fn launch_command(id: &str) -> String {
    format!("horizon-launcher play --instance {id}")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PrepareStop {
    Inline,
    Separate,
}

fn prepare_stop(
    active: bool,
    updating: Option<f32>,
    installing: Option<Option<f32>>,
    occupied: bool,
) -> Option<PrepareStop> {
    active.then_some(if updating.is_some() || installing.is_some() || occupied {
        PrepareStop::Separate
    } else {
        PrepareStop::Inline
    })
}

fn play_busy_caption(label: &str, progress: Option<f32>) -> String {
    match progress {
        Some(p) => format!("{label} {:.0}%", p * 100.),
        None => format!("{label}…"),
    }
}

fn wait_for_mod_scan(running: bool, pending: bool) -> bool {
    !running && pending
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(debug_assertions)]
    #[gpui::test]
    async fn play_notice_wraps_long_errors(cx: &mut gpui::TestAppContext) {
        struct ErrorNotice;

        impl Render for ErrorNotice {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().w(px(300.)).child(play_notice(
                    "Could not read the instance settings. Check the file permissions and retry saving your settings.".into(),
                    &Theme::for_appearance(
                        backend::Appearance::Dark,
                        horizon_launcher::themes::Accent::VIOLET,
                        gpui::WindowAppearance::Dark,
                    ),
                ))
            }
        }

        let (_, window) = cx.add_window_view(|_, _| ErrorNotice);
        let message = window.debug_bounds("home-play-notice-message").unwrap();
        assert!(message.right() <= px(300.));
        assert!(message.size.height > px(20.), "the error wraps");
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    async fn play_notice_offers_a_copy_error_button(cx: &mut gpui::TestAppContext) {
        struct ErrorNotice;

        impl Render for ErrorNotice {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().w(px(300.)).child(play_notice(
                    "Could not read the instance settings.".into(),
                    &Theme::for_appearance(
                        backend::Appearance::Dark,
                        horizon_launcher::themes::Accent::VIOLET,
                        gpui::WindowAppearance::Dark,
                    ),
                ))
            }
        }

        let (_, window) = cx.add_window_view(|_, _| ErrorNotice);
        let copy = window.debug_bounds("home-play-notice-copy").unwrap();
        assert!(copy.size.width > px(0.) && copy.size.height > px(0.));
    }

    #[test]
    fn an_unrelated_install_keeps_its_progress_and_prepare_gets_its_own_stop() {
        use PrepareStop::{Inline, Separate};
        for (update, install) in [
            (Some(0.5), None),
            (None, Some(None)),
            (None, Some(Some(0.2))),
        ] {
            assert_eq!(prepare_stop(true, update, install, false), Some(Separate));
            assert_eq!(prepare_stop(false, update, install, false), None);
        }
        assert_eq!(prepare_stop(true, None, None, true), Some(Separate));
        assert_eq!(prepare_stop(true, None, None, false), Some(Inline));
    }

    #[test]
    fn a_pending_scan_delays_play_but_keeps_stop_available() {
        assert!(wait_for_mod_scan(false, true));
        assert!(!wait_for_mod_scan(true, true));
        assert!(!wait_for_mod_scan(false, false));
    }

    #[test]
    fn play_shows_one_ellipsis_while_reading_mods() {
        use crate::i18n::{tr_in, Language};

        for (language, expected) in [
            (Language::English, "Reading the mods…"),
            (Language::Russian, "Чтение модов…"),
        ] {
            let label = tr_in(language, MOD_SCAN_BUSY_LABEL);
            assert_eq!(play_busy_caption(label, None), expected);
        }
    }

    #[test]
    fn an_edition_tab_goes_to_that_editions_instance_played_last() {
        use horizon_launcher::instances::{Instance, JavaGame, Kind};
        use std::time::{SystemTime, UNIX_EPOCH};
        let at = |secs: u64| Some(UNIX_EPOCH + Duration::from_secs(secs));
        let one = |id: &str, kind: Kind, java: bool, last: Option<SystemTime>| Instance {
            id: id.into(),
            name: id.into(),
            kind,
            work: Default::default(),
            home: Default::default(),
            icon: None,
            group: None,
            version: None,
            held: Default::default(),
            played: Duration::ZERO,
            last_played: last,
            launch: Default::default(),
            java: java.then(JavaGame::default),
            native_profile: Default::default(),
        };
        let list = [
            one("horizon", Kind::Default, false, at(50)),
            one("vanilla-old", Kind::Own, true, at(10)),
            one("vanilla-new", Kind::Own, true, at(20)),
            one("port:pack", Kind::Port, true, at(99)),
            one("mine", Kind::Own, false, None),
        ];
        let id = |java| edition_pick(&list, java).map(|i| i.id.as_str());
        // A modpack isn't selected from Home, however recent.
        assert_eq!(id(true), Some("vanilla-new"));
        assert_eq!(id(false), Some("horizon"));
        // Never played: the first listed; none of an edition: none (New instance opens).
        let fresh = [
            one("a", Kind::Own, true, None),
            one("b", Kind::Own, true, None),
        ];
        assert_eq!(edition_pick(&fresh, true).map(|i| i.id.as_str()), Some("a"));
        assert!(edition_pick(&fresh, false).is_none());
    }

    #[test]
    fn played_time_reads_as_the_mockup_writes_it() {
        let h = |s: u64| played_for(Duration::from_secs(s));
        assert_eq!(h(148_000), "41 hours");
        assert_eq!(h(5_400), "1 hour");
        assert_eq!(h(1_500), "25 min");
    }

    #[test]
    fn the_total_shows_only_when_it_says_more_than_the_instance() {
        let total = |played: u64, all: u64| {
            total_for(Duration::from_secs(played), Duration::from_secs(all))
        };
        assert_eq!(total(148_000, 432_000).as_deref(), Some("120 hours"));
        // The only one played, minutes more elsewhere, and a total that could not be read.
        assert_eq!(total(148_000, 148_000), None);
        assert_eq!(total(148_000, 148_600), None);
        assert_eq!(total(148_000, 0), None);
    }

    #[test]
    fn last_played_counts_hours_within_a_day_then_days() {
        let m = |min: u64| Duration::from_secs(min * 60);
        assert_eq!(since(m(0), 0, "2026-11-03"), "just now");
        assert_eq!(since(m(25), 0, "2026-11-03"), "25 min ago");
        assert_eq!(since(m(130), 0, "2026-11-03"), "2 hours ago");
        // Under 24 hours, even across midnight.
        assert_eq!(since(m(20 * 60), 1, "2026-11-02"), "20 hours ago");
        assert_eq!(since(m(30 * 60), 1, "2026-11-02"), "yesterday");
        assert_eq!(since(m(3 * 24 * 60), 3, "2026-10-31"), "Oct 31");
    }

    #[test]
    fn the_invite_code_stays_beside_the_buttons_while_it_fits_at_its_narrowest() {
        let field = (280., 340.);
        // Room for the buttons, the gap and the narrowest field: one row, under 1280 px too.
        assert_eq!(
            invite_slot(Some(810.), Some(520.), FOLDER_MORE, field, false),
            InviteSlot::Beside {
                min: 280.,
                max: 340.
            }
        );
        // A pixel short: it goes under the buttons, as wide as they show (without the ⋯'s room).
        assert_eq!(
            invite_slot(Some(809.), Some(520.), FOLDER_MORE, field, true),
            InviteSlot::Below { width: 476. }
        );
    }

    #[test]
    fn the_wrapped_invite_code_is_never_narrower_than_its_narrowest_nor_wider_than_the_bar() {
        let field = (280., 340.);
        assert_eq!(
            invite_slot(Some(400.), Some(250.), FOLDER_MORE, field, false),
            InviteSlot::Below { width: 280. }
        );
        assert_eq!(
            invite_slot(Some(260.), Some(250.), 0., field, false),
            InviteSlot::Below { width: 260. }
        );
    }

    #[test]
    fn before_the_first_frame_the_window_width_guesses_the_invite_codes_place() {
        let field = (280., 340.);
        assert_eq!(
            invite_slot(None, None, FOLDER_MORE, field, true),
            InviteSlot::Beside {
                min: 280.,
                max: 340.
            }
        );
        assert_eq!(
            invite_slot(Some(900.), None, FOLDER_MORE, field, false),
            InviteSlot::Below { width: 340. }
        );
    }

    #[test]
    /// Right padding for the invite code text field. In English ("Join"), the button is ~58 px wide,
    /// so 84 px leaves a clean margin from the button placed at right: 8 px. In locales with longer
    /// labels (French "Rejoindre", German "Beitreten", Ukrainian "Приєднатися"), the button is wider;
    /// expand the field's padding so the button never overlaps the entered text or placeholder (#9507).
    fn friend_code_padding_right_clears_localized_join_button() {
        for label in [
            "Join",
            "Rejoindre",
            "Beitreten",
            "Приєднатися",
            "Unirse",
            "Dołącz",
            "Reunir-se",
        ] {
            let pr = friend_code_padding_right(label);
            let btn_width = 28. + label.chars().count() as f32 * 8.5;
            let btn_right_extent = 8. + btn_width;
            assert!(
                pr >= btn_right_extent + 10.,
                "padding {pr} must clear button right extent {btn_right_extent} for label '{label}'"
            );
        }
    }
}
