//! The Mods tab's build card and the per-mod route chips (docs/modding/src/how-to/native-mods.md).
//! The card picks the build mode, shows where a build is (a percentage, one pill per stage) and
//! cancels it. A chip on each native mod says how it reaches the game; its menu gives the reason
//! and the actions.
use super::*;
use crate::glass_ui as ui;
use horizon_launcher::held_update;
use native_mods::{Profile, Route, Stage};
use native_status::State;
use std::rc::Rc;

/// Build status for one fingerprint. The status and unbuilt ids arrive together.
#[derive(Default)]
pub(super) struct NativeStateMemo {
    // Each cache miss allocates its own key, even when revisiting a fingerprint.
    key: Rc<str>,
    pub(super) state: Option<State>,
    pub(super) unbuilt: Vec<String>,
    /// The mods folder it was read from, and the last result read there: while the folder is
    /// read again (a mod switched on or off), the page keeps showing that one instead of
    /// blinking to "Reading the mods".
    home: std::path::PathBuf,
    before: Option<(State, Vec<String>)>,
}

/// Per-render snapshot of the selected instance's native build state and routes,
/// fetched once per list render so visible rows do not re-fingerprint disk state
/// or clone `Routes` on every row.
#[derive(Default)]
pub(super) struct NativeRowSnapshot {
    pub(super) state: Option<State>,
    pub(super) unbuilt: Vec<String>,
    pub(super) routes: native_mods::Routes,
}

impl NativeRowSnapshot {
    pub(super) fn mod_unbuilt(&self, id: &str) -> Option<bool> {
        self.state.map(|_| self.unbuilt.iter().any(|u| u == id))
    }

    pub(super) fn route_is_invalid(&self, id: &str) -> bool {
        self.routes
            .mods
            .iter()
            .any(|(m, route)| m == id && matches!(route, Route::Invalid { .. }))
    }
}

impl NativeStateMemo {
    pub(super) fn preview(state: State, unbuilt: Vec<String>) -> Self {
        Self {
            state: Some(state),
            unbuilt,
            ..Self::default()
        }
    }

    /// The unbuilt ids to show, of the same read as [`Self::shown`].
    fn shown_unbuilt(&self) -> &[String] {
        match (&self.state, &self.before) {
            (None, Some((_, unbuilt))) => unbuilt,
            _ => &self.unbuilt,
        }
    }

    #[cfg(test)]
    fn mod_unbuilt(&self, id: &str) -> Option<bool> {
        self.shown()?;
        Some(self.shown_unbuilt().iter().any(|u| u == id))
    }

    /// The result to show: the current one, else the last one from the same folder.
    fn shown(&self) -> Option<State> {
        self.state.or(self.before.as_ref().map(|(state, _)| *state))
    }

    fn finish(&mut self, key: &Rc<str>, state: State, unbuilt: Vec<String>) -> bool {
        if !Rc::ptr_eq(&self.key, key) {
            return false;
        }
        self.state = Some(state);
        self.unbuilt = unbuilt;
        true
    }
}

/// The running or finished native snapshot; serialize readers to avoid racing cache leases.
pub(super) struct RouteMemo {
    home: std::path::PathBuf,
    /// The game build the routes were judged against.
    base: Option<String>,
    key: String,
    /// While `pending`, the routes last found for this folder.
    routes: native_mods::Routes,
    pending: bool,
}

impl RouteMemo {
    fn routes_for(&self, home: &std::path::Path, base: Option<&str>) -> native_mods::Routes {
        if self.home == home && self.base.as_deref() == base {
            self.routes.clone()
        } else {
            native_mods::Routes::default()
        }
    }
}

/// What to show after a read of the folder, given the routes shown until then. A mod that is off
/// isn't read, so its last route stays for when it is turned back on. A failed read says nothing
/// about the mods that are on: their old routes go.
fn carried(
    read: Result<native_mods::Routes, String>,
    last: &native_mods::Routes,
    is_on: impl Fn(&str) -> bool,
) -> native_mods::Routes {
    let failed = read.is_err();
    let mut routes = read.unwrap_or_default();
    for (id, route) in &last.mods {
        if !(failed && is_on(id)) && !routes.mods.iter().any(|(read, _)| read == id) {
            routes.mods.push((id.clone(), route.clone()));
        }
    }
    routes
}

/// The update check for one instance and newer game, while it runs and once it ended.
pub(super) struct UpdateMemo {
    home: std::path::PathBuf,
    /// The version played, and the newer one it would move to.
    plays: String,
    to: String,
    key: String,
    /// While `pending`, what the last check of this folder and move said, if one ended.
    result: Option<Result<native_mods::UpdateCheck, String>>,
    pending: bool,
    /// The check under way. Dropped with the memo, so a check that was replaced, or whose card
    /// was cleared, answers nothing.
    task: Option<gpui::Task<()>>,
}

impl UpdateMemo {
    /// The memo of a check about to run. A mod switched on or off changes the key: what was
    /// said of the same folder and move stays up while the mods are checked again.
    fn checking(
        last: Option<Self>,
        home: std::path::PathBuf,
        plays: String,
        to: String,
        key: String,
    ) -> Self {
        let result = last
            .filter(|last| last.home == home && last.plays == plays && last.to == to)
            .and_then(|last| last.result);
        UpdateMemo {
            home,
            plays,
            to,
            key,
            result,
            pending: true,
            task: None,
        }
    }

    /// Takes its ended check's result.
    fn finish(&mut self, result: Result<native_mods::UpdateCheck, String>) {
        self.result = Some(result);
        self.pending = false;
    }
}

/// What a mod in the list is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ModKind {
    /// Rust compiled into the game.
    Native,
    /// A sandboxed `mod.wasm`: never needs a build.
    Wasm,
    /// Data and assets only.
    Content,
}

impl ModKind {
    pub(super) fn of(manifest: &horizon_platform::mod_package::manifest::Manifest) -> Self {
        if manifest.native.is_some() {
            Self::Native
        } else if manifest.wasm.is_some() {
            Self::Wasm
        } else {
            Self::Content
        }
    }

    /// What the badge means, for its tooltip.
    pub(super) fn hint(self) -> &'static str {
        match self {
            Self::Native => tr("Has its own program code. It runs inside your game and is built on this computer, so it needs your permission first."),
            Self::Wasm => tr("Has its own program code, run in a protected sandbox. It never needs a build."),
            Self::Content => tr("Only data and pictures, no program code. It never needs a build."),
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Native => tr("Native"),
            Self::Wasm => tr("WebAssembly"),
            Self::Content => tr("Content"),
        }
    }
}

/// The colours a card or chip draws with, in either look.
#[derive(Clone, Copy)]
struct Pal {
    ink: Hsla,
    muted: Hsla,
    faint: Hsla,
    accent: Hsla,
    success: Hsla,
    warn: Hsla,
    danger: Hsla,
}

impl Pal {
    fn of(t: &Theme) -> Self {
        if t.glass {
            Self {
                ink: ui::white(1.),
                muted: ui::white(0.6),
                faint: ui::white(0.07),
                accent: t.accent,
                success: ui::live(),
                warn: ui::warn(),
                danger: ui::danger(),
            }
        } else {
            Self {
                ink: t.ink,
                muted: t.muted,
                faint: t.well,
                accent: t.accent,
                success: t.success,
                warn: t.warn,
                danger: t.danger,
            }
        }
    }
}

/// What a native mod's chip and menu say about how it reaches the game.
pub(super) struct RouteFacts {
    glyph: &'static str,
    color: Hsla,
    pub(super) headline: SharedString,
    reason: String,
}

impl RouteFacts {
    pub(super) fn color(&self) -> Hsla {
        self.color
    }
}

/// The share of a whole build each stage covers, for the one percentage the card and the Play
/// button both show. `None` while the mods compile and nothing says how far: a number standing
/// still there reads as a frozen build (#28585).
pub(super) fn percent(progress: Option<native_mods::Progress>) -> Option<u32> {
    let Some(p) = progress else { return Some(0) };
    if p.stage == Stage::Compile && p.fraction.is_none() {
        return None;
    }
    let (from, span) = match p.stage {
        Stage::Prepare => (0., 0.15),
        Stage::Compile => (0.15, 0.8),
        Stage::Install => (0.95, 0.05),
    };
    Some(((from + span * p.fraction.unwrap_or(0.).clamp(0., 1.)) * 100.).round() as u32)
}

impl Launcher {
    /// The worlds stop of the instance on screen, if one is pending: its choice row is the only
    /// way on, so the panel's Build and the menu's Build now wait for it.
    fn worlds_stop(&self, mine: bool) -> Option<&native_mods::AtStake> {
        self.native_worlds.as_ref().filter(|_| mine)
    }

    /// Whether the worlds stop on screen is about mod `mod_id`: its switch and its menu's Turn
    /// off wait for the choice, which backs up the worlds that hold its content.
    pub(super) fn stop_names(&self, mod_id: &str) -> bool {
        let here = self
            .selected_instance()
            .map(|instance| instance.id.as_str());
        self.native_for.as_deref() == here
            && self
                .worlds_stop(true)
                .is_some_and(|stake| stake.mods.iter().any(|id| id == mod_id))
    }

    /// A build stopped for worlds at stake: the choice is shown, and the mods that failed to
    /// compile stay marked past it.
    pub(super) fn keep_stop(&mut self, stake: &native_mods::AtStake) {
        self.native_worlds = Some(stake.clone());
        self.mods.unbuilt = self
            .native_for
            .clone()
            .map(|instance| (instance, stake.unbuilt.clone()));
    }

    /// The mods the selected instance's native build left out, as the build recorded them.
    pub(super) fn native_left_out(&self) -> Vec<native_mods::LeftOut> {
        if self.mod_preview.active {
            return self.mod_preview.left_out.clone();
        }
        self.selected_instance()
            .and_then(|instance| self.version_of(instance))
            .and_then(|version| self.native_build_of(version))
            .map(|build| build.left_out)
            .unwrap_or_default()
    }

    /// The selected instance's build card: the build mode, and the build under way or its end.
    pub(super) fn native_build(&self, cx: &mut Context<Self>) -> Option<Div> {
        let t = self.theme;
        let pal = Pal::of(&t);
        let instance = self.selected_instance()?;
        let state = self.native_state_shown(instance, cx)?;
        let mine = self.native_for.as_deref() == Some(instance.id.as_str());
        let building = self.native_step.as_ref().filter(|_| mine);
        let error = self.native_error.as_ref().filter(|_| mine);
        let asks_again = error.is_none() || self.update_refused(instance);
        let update = (building.is_none() && asks_again && state != State::NoMods)
            .then(|| self.update_card(instance, pal, cx))
            .flatten();
        let mut card = div().flex().flex_col().gap(px(12.)).child(self.mode_head(
            state,
            error,
            mine,
            update.is_some(),
            pal,
            cx,
        ));
        card = match building {
            Some(step) => card.child(self.panel().child(self.building_card(step, pal, cx))),
            None => card.child(self.mode_status(error, mine, pal, cx)),
        };
        Some(card.children(update))
    }

    /// Whether the error shown is an update's: its card stays under it, as the way to look at the
    /// mods and try again. A build of the version played has its own Build button instead, and
    /// worlds at stake their own choice.
    fn update_refused(&self, instance: &instances::Instance) -> bool {
        let to = (self.version_of(instance))
            .and_then(|plays| native_mods::update_for(plays, &self.installed));
        self.worlds_stop(true).is_none()
            && failed_update(
                self.native_failed_request.as_ref(),
                &instance.id,
                to.as_deref(),
            )
    }

    /// Before an update of an instance with native mods (design-fit §10.1): when a newer release
    /// or Nightly is installed, every mod is checked against it first, and the card says how
    /// many fit and which will be switched off. Update builds on it; staying changes nothing.
    /// When worlds were saved with a mod it switches off, staying is the default and the other
    /// choice backs those worlds up first.
    fn update_card(
        &self,
        instance: &instances::Instance,
        pal: Pal,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if let Some(check) = self.mod_preview.update.clone() {
            let plays = "nightly-2026-11-10";
            return Some(self.update_panel(check, plays, String::new(), false, pal, cx));
        }
        if self.native_step.is_some() || self.settings.native_mods_allowed_at.is_none() {
            return None;
        }
        let plays = self.version_of(instance)?.clone();
        let to = native_mods::update_for(&plays, &self.installed)?;
        let home = self.mods.home();
        let key = format!(
            "{}{to}",
            native_status::fingerprint(&home, Some(to.as_str()))
        );
        if self.mods.update_stayed.borrow().as_deref() == Some(key.as_str())
            || instance.held.stayed.as_deref() == Some(to.as_str())
        {
            return Some(self.update_later(&to, pal, cx));
        }
        let mut memo = self.mods.native_update.borrow_mut();
        let changed = memo.as_ref().is_none_or(|memo| memo.key != key);
        if changed {
            *memo = Some(UpdateMemo::checking(
                memo.take(),
                home.clone(),
                plays.clone(),
                to.clone(),
                key.clone(),
            ));
        }
        let shown = memo
            .as_ref()
            .and_then(|memo| Some((memo.result.clone()?, memo.pending)));
        drop(memo);
        if changed {
            let on = plays.clone();
            let work = cx.background_executor().spawn(async move {
                native_mods::update_check(&home, &on, &to).map_err(String::from)
            });
            let task = cx.spawn(async move |this, cx| {
                let result = work.await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(memo) = this.mods.native_update.borrow_mut().as_mut() {
                        memo.finish(result);
                    }
                    cx.notify();
                });
            });
            if let Some(memo) = self.mods.native_update.borrow_mut().as_mut() {
                memo.task = Some(task);
            }
        }
        let (result, checking) = shown?;
        // Without a complete plan there is no safe switch to offer. Keep
        // the reason and the way to ask again on the card.
        Some(match result {
            Ok(check) => self.update_panel(check, &plays, key, checking, pal, cx),
            Err(why) => self.panel().child(
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(8.))
                    .child(text_in(13., pal.warn).child(why))
                    .child(self.retry_update(checking, cx)),
            ),
        })
    }

    /// The update summary and the choices available before switching. While `checking` the mods
    /// again, the summary is the last one's: its choices can't be taken.
    fn update_panel(
        &self,
        check: native_mods::UpdateCheck,
        plays: &str,
        key: String,
        checking: bool,
        pal: Pal,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let current = native_mods::about(plays).map_or_else(|| plays.to_owned(), |a| a.base);
        // Two updates of one day share a name: the button then says it keeps what is played.
        let same_name = horizon_launcher::nightly::update_name(&current).is_some()
            && horizon_launcher::nightly::update_name(&current)
                == horizon_launcher::nightly::update_name(&check.to);
        let stayed = check.to.clone();
        let stay = button(
            "native-update-stay",
            match same_name {
                true => tr("Keep the version you have").to_string(),
                false => native_mods::fit::stay(&current),
            },
            if check.worlds.is_empty() {
                Kind::Secondary
            } else {
                Kind::Primary
            },
            &t,
        );
        let stay_now = cx.listener(move |this, _: &ClickEvent, _, cx| {
            *this.mods.update_stayed.borrow_mut() = Some(key.clone());
            // Staying ends an update that was refused, and what it said.
            this.native_error = None;
            this.native_failed_mods.clear();
            // Kept for the next start too; in this window the answer holds even unsaved.
            let id = this.selected_instance().map(|i| i.id.clone());
            if let Some(Err(e)) = id.map(|id| held_update::stay(&id, &stayed)) {
                this.client_error = Some(e);
            }
            this.reload_instances();
            cx.notify();
        });
        let stay = match checking {
            true => disabled(stay),
            false => stay.on_click(stay_now),
        };
        let to = check.to.clone();
        let back_up = !check.worlds.is_empty();
        let (agreed, along) = (check.agreed.clone(), check.along.clone());
        let take = button(
            "native-update-take",
            if back_up {
                native_mods::fit::back_up_and_update(check.worlds.len())
            } else if check.retry {
                tr("Update anyway")
            } else {
                native_mods::fit::update()
            },
            if back_up {
                Kind::Secondary
            } else {
                Kind::Primary
            },
            &t,
        );
        let take_now = cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.update_native(to.clone(), agreed.clone(), along.clone(), cx);
            cx.notify();
        });
        let take = match checking {
            true => disabled(take),
            false => take.on_click(take_now),
        };
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(text_in(13., pal.ink).child(check.summary.clone()))
            .children(
                (check.along.iter().flat_map(|along| &along.mods.fitting))
                    .map(held_update::replaced)
                    .chain(check.notes.iter().cloned())
                    .map(|line| text_in(13., pal.ink).child(line)),
            );
        if back_up {
            body = body.child(text_in(13., pal.warn).child(match &check.along {
                Some(along) => held_update::worlds_text(along),
                None => native_mods::fit::update_worlds(&check.worlds),
            }));
        }
        // The default choice first.
        let choices = div().flex().flex_wrap().gap(px(8.));
        let choices = if back_up {
            choices.child(stay).child(take)
        } else {
            choices.child(take).child(stay)
        };
        let retry = check.retry.then(|| self.retry_update(checking, cx));
        self.panel().child(body.child(choices.children(retry)))
    }

    fn retry_update(&self, checking: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let retry = button(
            "native-update-retry",
            tr("Try again"),
            Kind::Secondary,
            &self.theme,
        );
        match checking {
            true => disabled(retry),
            false => retry.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                backend::ask_lists_again();
                this.mods.native_update.borrow_mut().take();
                cx.notify();
            })),
        }
    }

    /// After the player chose to stay: the update is one press away.
    fn update_later(&self, to: &str, pal: Pal, cx: &mut Context<Self>) -> Div {
        let name = held_update::build_name(to);
        let again = button(
            "native-update-again",
            trf("Update to {build}…", &[("build", &name)]),
            Kind::Secondary,
            &self.theme,
        )
        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            *this.mods.update_stayed.borrow_mut() = None;
            let id = this.selected_instance().map(|i| i.id.clone());
            if let Some(Err(e)) = id.map(|id| held_update::ask_again(&id)) {
                this.client_error = Some(e);
            }
            this.reload_instances();
            cx.notify();
        }));
        self.panel().child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(12.))
                .child(text_in(13., pal.ink).child(tr("A newer game build is installed.")))
                .child(again),
        )
    }

    /// Where the instance's native mods stand, read again only when what it depends on changes.
    pub(super) fn native_state_of(
        &self,
        instance: &instances::Instance,
        cx: &mut Context<Self>,
    ) -> Option<State> {
        if let Some(state) = self.mod_preview.state.filter(|_| self.mod_preview.active) {
            return Some(state);
        }
        let version = self.version_of(instance).cloned();
        let home = self.mods.home();
        let profile = Profile::Optimized;
        let key = format!(
            "{}{profile:?}",
            native_status::fingerprint(&home, version.as_deref())
        );
        let mut memo = self.mods.native_state.borrow_mut();
        if let Some(previous) = memo.as_ref().filter(|m| m.key.as_ref() == key) {
            return previous.state;
        }
        let key = Rc::<str>::from(key);
        let before = memo
            .take()
            .filter(|m| m.home == home)
            .and_then(|m| match m.state {
                Some(state) => Some((state, m.unbuilt)),
                None => m.before,
            });
        *memo = Some(NativeStateMemo {
            key: key.clone(),
            home: home.clone(),
            before,
            ..NativeStateMemo::default()
        });
        let work = cx.background_executor().spawn(async move {
            let built = version.as_deref().and_then(native_status::built);
            let enabled = native_status::enabled(&home);
            let state = native_status::in_mode(
                native_status::state(&enabled, built.as_deref()),
                version.as_deref().and_then(native_status::built_profile),
                profile,
            );
            let state = native_status::in_rules(
                state,
                version
                    .as_deref()
                    .is_some_and(native_status::built_by_these_rules),
            );
            // A build in another mode rebuilds every mod; otherwise only the changed ones.
            let unbuilt = match state {
                State::NotBuilt => enabled.into_iter().map(|m| m.0).collect(),
                _ => native_status::unbuilt(&enabled, built.as_deref()),
            };
            (state, unbuilt)
        });
        cx.spawn(async move |this, cx| {
            let (state, unbuilt) = work.await;
            let _ = this.update(cx, |this, cx| {
                let mut memo = this.mods.native_state.borrow_mut();
                if memo
                    .as_mut()
                    .is_some_and(|m| m.finish(&key, state, unbuilt))
                {
                    cx.notify();
                }
            });
        })
        .detach();
        None
    }

    /// Captures the selected instance's native build state, unbuilt ids and routes once for a
    /// list render so each visible mod row can read them without repeating filesystem fingerprints
    /// or cloning `Routes`.
    pub(super) fn native_row_snapshot(&self, cx: &mut Context<Self>) -> NativeRowSnapshot {
        // While the folder is read again, the last result from it (`native_state_shown`).
        let state = self
            .selected_instance()
            .and_then(|instance| self.native_state_shown(instance, cx));
        let unbuilt = if state.is_some() {
            self.mods
                .native_state
                .borrow()
                .as_ref()
                .map(|memo| memo.shown_unbuilt().to_vec())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let routes = self.native_routes(cx);
        NativeRowSnapshot {
            state,
            unbuilt,
            routes,
        }
    }

    /// [`Self::native_state_of`] for drawing: while the folder is read again, the last result
    /// from it, so the page doesn't flicker. Actions wait on `native_state_of` itself.
    pub(super) fn native_state_shown(
        &self,
        instance: &instances::Instance,
        cx: &mut Context<Self>,
    ) -> Option<State> {
        self.native_state_of(instance, cx).or_else(|| {
            let memo = self.mods.native_state.borrow();
            memo.as_ref().and_then(NativeStateMemo::shown)
        })
    }

    /// Whether the selected Horizon instance's native mods are being read: Play waits for them.
    pub(super) fn native_state_pending(&self, cx: &mut Context<Self>) -> bool {
        self.selected_instance()
            .filter(|i| i.java.is_none())
            .is_some_and(|i| self.native_state_of(i, cx).is_none())
    }

    /// A bordered panel, as the build card and its warning sit on the page.
    pub(super) fn panel(&self) -> Div {
        let t = self.theme;
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(16.))
            .when(t.glass, |d| {
                d.rounded(px(horizon_theme::glass::radius::LARGE))
                    .bg(ui::white(0.04))
            })
            .when(!t.glass, |d| d.bg(t.well))
    }

    /// "Build mode", and what the build needs next with its Build button.
    fn mode_head(
        &self,
        state: State,
        error: Option<&String>,
        mine: bool,
        asking: bool,
        pal: Pal,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        // Before permission the rows say "Needs permission": the header says the same.
        let allowed = self.settings.native_mods_allowed_at.is_some();
        let needs = match state {
            State::NoMods | State::UpToDate => None,
            _ if !allowed => Some(tr("Needs permission")),
            State::NotBuilt => Some(tr("Not built")),
            State::Outdated => Some(tr("Needs build")),
        };
        // A failure, not the worlds question (which stopped to ask, and failed nothing).
        let failed = error.is_some() && mine && self.worlds_stop(mine).is_none();
        // Its card offers its own way on (Switch off, Try again, Change version, Report).
        let way_on = error.and_then(|e| native_mods::sdk_cache::way_on(e));
        let remedy = failed && (!self.native_failed_mods.is_empty() || way_on.is_some());
        // The card's Try again is this same Build: one button for it.
        let retry_in_card = failed && way_on == Some(native_mods::sdk_cache::WayOn::Retry);
        let can_build = self.pending_consent.is_none()
            && !(self.native_step.is_some() && mine)
            // While worlds are at stake the choice row below is the only decision.
            && self.worlds_stop(mine).is_none()
            && !retry_in_card
            // The update card holds the retry of a refused update.
            && ((error.is_some() && !asking) || needs.is_some());
        let mut right = div().flex().items_center().gap(px(8.));
        if self.native_step.is_none() {
            // A failed build says so; its card below holds the way on.
            if failed {
                right = right.child(blocks::badge(tr("Build failed"), pal.danger, &t));
            } else if let Some(label) = needs {
                right = right.child(blocks::badge(label, pal.warn, &t));
            } else if state == State::UpToDate && !asking {
                // Not beside an open question about updating, where it would read as "no update".
                right = right.child(blocks::badge(tr("Up to date"), pal.success, &t));
            }
        }
        if can_build && self.native_step.is_none() {
            // Build is where permission is asked for, so it says so until it was given.
            let label = match self.settings.native_mods_allowed_at {
                Some(_) => tr("Build"),
                None => tr("Allow and build"),
            };
            // Under a failure with its own way on, that is the main action: Build steps back.
            let kind = match remedy {
                true => Kind::Secondary,
                false => Kind::Primary,
            };
            right = right.child(
                button("native-build", label, kind, &t).on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        if this.settings.native_mods_allowed_at.is_some() {
                            this.build_native();
                        } else {
                            this.request_native_build_consent();
                        }
                        cx.notify();
                    },
                )),
            );
        }
        // On the list's 12 px inset, like the count and Find mods above it.
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .px(px(12.))
            .child(
                text_in(14., pal.ink)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tr("Mod build")),
            )
            .child(right)
    }

    /// Under the cards, when no build runs: a failed build's error, how the last one ended, and
    /// another instance's build holding this one.
    fn mode_status(
        &self,
        error: Option<&String>,
        mine: bool,
        pal: Pal,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let other = self.native_step.is_some() && !mine;
        let mut card = div().flex().flex_col().gap(px(10.));
        // Each message sits in the same card as the update question, its actions inside it.
        if let Some(e) = error {
            // An icon in the message's colour, the words in body ink, the actions under them.
            let tone = match self.worlds_stop(mine) {
                Some(_) => pal.warn,
                None => pal.danger,
            };
            let error_copy_text = e.clone();
            let mut message = self.panel().child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap(px(10.))
                            .child(blocks::icon("info-box", 16., tone).mt(px(2.)))
                            .child(text_in(13., pal.ink).flex_1().min_w_0().child(e.clone())),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(8.))
                            .children(
                                self.native_failed_mods
                                    .iter()
                                    .filter(|id| mine && !self.stop_names(id))
                                    .map(|id| self.switch_off_button(id, cx)),
                            )
                            .children(self.remove_unreadable_buttons(mine, cx))
                            .children(self.refusal_button(e, cx))
                            .children(self.install_tools_button(e, cx))
                            .child(
                                button("native-copy-error", tr("Copy error"), Kind::Ghost, &t)
                                    .on_click(move |_: &ClickEvent, _, cx| {
                                        copy_to_clipboard(
                                            cx,
                                            gpui::ClipboardItem::new_string(
                                                error_copy_text.clone(),
                                            ),
                                        )
                                    }),
                            )
                            .child(
                                button("native-show-log", tr("View build log"), Kind::Ghost, &t)
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.native_log_open();
                                        cx.notify();
                                    })),
                            ),
                    ),
            );
            if let Some(stake) = self.worlds_stop(mine) {
                message = message.child(self.worlds_choice(stake, pal, cx));
            }
            card = card.child(message);
        }
        if let Some(done) = self.native_done.as_ref().filter(|_| mine) {
            card = card.child(
                self.panel()
                    .child(text_in(13., pal.muted).child(done.clone())),
            );
        }
        if other {
            let name = self
                .native_for
                .as_deref()
                .and_then(|id| self.instances.list.iter().find(|i| i.id == id))
                .map_or("", |i| i.name.as_str());
            card = card.child(self.panel().child(text_in(13., pal.muted).child(trf(
                "{instance} is building: one build at a time.",
                &[("instance", name)],
            ))));
        }
        card
    }

    /// The button for the way on a refused build offers: another game build, a report, or
    /// another try once the connection is back.
    fn refusal_button(&self, error: &str, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let t = self.theme;
        Some(match native_mods::sdk_cache::way_on(error)? {
            native_mods::sdk_cache::WayOn::OtherBuild => {
                let instance = self.selected_instance()?.clone();
                button(
                    "native-change-version",
                    tr("Change version"),
                    Kind::Primary,
                    &t,
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.open_instance_sheet(instance.clone(), glass_sheet::SheetTab::Installation);
                    cx.notify();
                }))
            }
            native_mods::sdk_cache::WayOn::Report => {
                button("native-report", tr("Report"), Kind::Primary, &t)
                    .on_click(|_, _, cx| cx.open_url(&backend::issues_url()))
            }
            native_mods::sdk_cache::WayOn::Retry => {
                button("native-retry", tr("Try again"), Kind::Primary, &t).on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        this.build_native();
                        cx.notify();
                    },
                ))
            }
        })
    }

    /// Capture the failed build before starting the system installer. A
    /// version change can start between drawing this card and handling the
    /// press: leave the failure and its retry intact in that case.
    pub(super) fn begin_tools_install(&mut self) -> bool {
        if self.picker.builds.busy() {
            return false;
        }
        // Resume this instance, base and back-up choice even if the player
        // selects another instance while the installer runs.
        self.native_tools_install = self.native_failed_request.clone().or_else(|| {
            self.native_for
                .clone()
                .map(|id| (id, None, native_mods::BackUp::Ask))
        });
        self.native_error = Some(tr("Installing the build tools…").into());
        true
    }

    /// Linux lacks the system's build tools: Install adds them with the distribution's package
    /// manager (the system asks for the password), then builds again.
    fn install_tools_button(&self, error: &str, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        if self.picker.builds.busy() {
            return None;
        }
        let command = horizon_launcher::rust_toolchain::tools_install_command(error)?.to_owned();
        Some(
            button(
                "native-install-tools",
                tr("Install"),
                Kind::Primary,
                &self.theme,
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if !this.begin_tools_install() {
                    return;
                }
                let command = command.clone();
                let request = this.native_tools_install.clone();
                let work = cx.background_executor().spawn(async move {
                    horizon_launcher::rust_toolchain::install_tools(&command)
                });
                cx.spawn(async move |this, cx| {
                    let installed = work.await;
                    let _ = this.update(cx, |this, cx| {
                        // A build started meanwhile cleared `native_tools_install` and owns
                        // the card: this install's end neither clears nor replaces its error.
                        if this.native_tools_install == request {
                            this.native_tools_install = None;
                            match installed {
                                Ok(()) => {
                                    this.native_error = None;
                                    if let Some((id, base, back_up)) = request.clone() {
                                        if let Some(instance) =
                                            instances::list().into_iter().find(|i| i.id == id)
                                        {
                                            this.build_native_for(instance, base, back_up);
                                        }
                                    }
                                }
                                Err(e) => this.native_error = Some(e),
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
                cx.notify();
            })),
        )
    }

    /// The button that switches a mod that stopped the build off, as its row's menu does.
    fn switch_off_button(&self, id: &str, cx: &mut Context<Self>) -> Stateful<Div> {
        let mod_id = id.to_owned();
        button(
            SharedString::from(format!("native-off-{id}")),
            trf("Switch off {mod}", &[("mod", id)]),
            Kind::Primary,
            &self.theme,
        )
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.mods.message =
                horizon_launcher::browser::java::set_enabled(&this.mods.home(), &mod_id, false)
                    .err()
                    .map(Err);
            this.native_error = None;
            this.native_failed_mods.clear();
            this.instance_mods_changed();
            cx.notify();
        }))
    }

    /// A button per unreadable mod of the selected instance, taking its file out. An update's
    /// downloaded copies are not the instance's: none for them.
    fn remove_unreadable_buttons(&self, mine: bool, cx: &mut Context<Self>) -> Vec<Stateful<Div>> {
        let Some(instance) = self.selected_instance().filter(|_| mine) else {
            return Vec::new();
        };
        self.native_unreadable
            .iter()
            .filter(|(_, path)| path.starts_with(&instance.home) && path.exists())
            .map(|(_, path)| {
                // By file name: two broken files can give the same mod id.
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                let path = path.clone();
                button(
                    SharedString::from(format!("native-remove-{name}")),
                    trf("Remove {name}", &[("name", &name)]),
                    Kind::Primary,
                    &self.theme,
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.remove_unreadable(&path);
                    cx.notify();
                }))
            })
            .collect()
    }

    /// Takes the unreadable mod at `path` out of the selected instance, with what tracks it.
    pub(super) fn remove_unreadable(&mut self, path: &std::path::Path) {
        let home = self.mods.home();
        // Read again: the player may have replaced the file since the card was drawn.
        let still_broken = native_status::unreadable_files(&home)
            .iter()
            .any(|(_, broken)| broken == path);
        if still_broken {
            self.mods.message = remove_mod_file(&home, path).err().map(Err);
        }
        if !still_broken || !path.exists() {
            self.native_error = None;
            self.native_unreadable.clear();
        }
        self.mods.reload_installed();
        self.instance_mods_changed();
    }

    /// The choice when the build would switch off mods that worlds were saved with (the error
    /// above names them): staying is the default and changes nothing; the other choice backs
    /// those worlds up, where it says, then builds without the mods.
    /// The stay button's label: stay on the build the instance plays now
    /// when that is a different build than the stopped one; otherwise just
    /// don't build (#24311).
    fn stay_choice_label(stay: &str, base: &str) -> String {
        if !stay.is_empty() && stay != base {
            native_mods::fit::stay(stay)
        } else {
            native_mods::fit::dont_build().to_string()
        }
    }

    fn worlds_choice(&self, stake: &native_mods::AtStake, pal: Pal, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        // The same build again: on the base it stopped on, the worlds backed up first.
        let (base, agreed) = (stake.base.clone(), stake.agreed.clone());
        // The label names the build played now, read at render: the stop
        // captured `stake.stay` earlier, and the player may have changed
        // version since (#24312 review on #24311).
        let current = self
            .selected_instance()
            .map(native_mods::playing)
            .unwrap_or_default();
        let stay = Self::stay_choice_label(&current, &stake.base);
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(text_in(13., pal.muted).child(trf(
                "Backups go to {path}, one zip per world.",
                &[("path", &short(&stake.backups))],
            )))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(
                        button("native-worlds-stay", stay, Kind::Primary, &t).on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.native_worlds = None;
                                this.native_error = None;
                                // Staying declines the build, and with it any pending
                                // launch after it (#24311).
                                this.play_after_build = None;
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        button(
                            "native-worlds-back-up",
                            native_mods::fit::back_up_and_build(
                                stake.worlds.len(),
                                self.play_after_build.is_some(),
                            ),
                            Kind::Secondary,
                            &t,
                        )
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                this.build_native_on(Some(base.clone()), agreed.clone());
                                cx.notify();
                            },
                        )),
                    ),
            )
    }

    /// The card while a build runs: a large percentage, a bar, a pill per stage, and the log and
    /// cancel buttons.
    fn building_card(&self, step: &str, pal: Pal, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let progress = self.native_progress;
        let percent = percent(progress);
        let stage = progress.map(|p| p.stage);
        let pills = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .children(Stage::ALL.map(|s| {
                let label = match (s, self.native_prepare_first.as_ref().and_then(|p| p.step())) {
                    (Stage::Prepare, Some(step)) => tr(step.name()),
                    _ => s.label(),
                };
                let (color, glyph) = match stage {
                    Some(now) if now == s => (pal.accent, None),
                    Some(now) if now > s => (pal.success, Some("tick-02")),
                    _ => (pal.muted, None),
                };
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .h(px(24.))
                    .px(px(10.))
                    .rounded_full()
                    .bg(color.opacity(if stage == Some(s) { 0.18 } else { 0.1 }))
                    .children(glyph.map(|g| ui::icon(g, 12., color)))
                    .child(text_in(12., color).child(label))
            }));
        let radius = horizon_theme::glass::radius::CONTROL;
        let icons = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                ui::icon_button(
                    "native-build-log",
                    tr("Mod build log"),
                    "computer-terminal-01",
                    32.,
                    16.,
                    radius,
                    false,
                    &t,
                )
                .tooltip(ui::tip(tr("Mod build log")))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.native_log_open();
                    cx.notify();
                })),
            )
            .child({
                let stop = ui::icon_button(
                    "native-build-cancel",
                    tr("Stop the build"),
                    "stop",
                    32.,
                    16.,
                    radius,
                    false,
                    &t,
                );
                match self.native_stopping {
                    true => stop.opacity(0.4).cursor_default(),
                    false => stop
                        .tooltip(ui::tip(tr("Stop the build")))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.stop_native_build();
                            cx.notify();
                        })),
                }
            });
        let bar = match percent {
            Some(percent) => div().h(px(6.)).w_full().rounded_full().bg(pal.faint).child(
                div()
                    .h_full()
                    .rounded_full()
                    .w(gpui::relative(percent as f32 / 100.))
                    .when(percent > 0, |d| d.min_w(px(6.)))
                    .bg(pal.accent),
            ),
            None => div().flex().w_full().child(progress_bar(None, &t)),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    // The number's height, so the card keeps its size without one.
                    .min_h(px(36.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .children(percent.map(|percent| {
                                ui::tabular(text_in(34., pal.ink))
                                    .line_height(px(36.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(format!("{percent}%"))
                            }))
                            .child(pills),
                    )
                    .child(icons),
            )
            .child(bar)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        ui::tabular(text_in(13., pal.muted))
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(step.to_owned()),
                    )
                    .child(
                        button(
                            "native-build-live-output",
                            if self.native_log.inline_open {
                                tr("Hide compiler output")
                            } else {
                                tr("Show compiler output")
                            },
                            Kind::Ghost,
                            &t,
                        )
                        .aria_expanded(self.native_log.inline_open)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.native_log_toggle_inline();
                            cx.notify();
                        })),
                    ),
            )
            .children(self.native_log_inline_pane())
            .children(self.first_build.map(|bytes| {
                text_in(13., pal.muted).child(trf(
                    "First time only: Horizon downloads a compiler ({size}) and the mod tools for this game. Later builds take seconds.",
                    &[("size", &storage::format_bytes(bytes))],
                ))
            }))
    }

    /// Each turned-on native mod's route; filesystem and release reads never run while drawing.
    pub(super) fn native_routes(&self, cx: &mut Context<Self>) -> native_mods::Routes {
        if self.mod_preview.active {
            return self.mod_preview.routes.clone();
        }
        let home = self.mods.home();
        let plays = self
            .selected_instance()
            .and_then(|instance| self.version_of(instance));
        let base = native_mods::base_for(plays.map(String::as_str), &self.installed, false);
        let key = format!(
            "{}{:?}",
            native_status::fingerprint(&home, base.as_deref()),
            self.settings.native_mods_allowed_at
        );
        let mut memo = self.mods.native_routes.borrow_mut();
        // A switch changes the key: the folder's last routes stay up while it is read again,
        // so the other rows don't flicker.
        let last = memo
            .as_ref()
            .map(|memo| memo.routes_for(&home, base.as_deref()))
            .unwrap_or_default();
        if memo
            .as_ref()
            .is_some_and(|memo| memo.pending || memo.key == key)
        {
            return last;
        }
        *memo = Some(RouteMemo {
            home: home.clone(),
            base: base.clone(),
            key: key.clone(),
            routes: last.clone(),
            pending: true,
        });
        drop(memo);
        let read = home.clone();
        let judged = base.clone();
        let work = cx.background_executor().spawn(async move {
            native_mods::routes(&read, base.as_deref()).map_err(String::from)
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                let mut memo = this.mods.native_routes.borrow_mut();
                let last = memo
                    .as_ref()
                    .map(|memo| memo.routes_for(&home, judged.as_deref()))
                    .unwrap_or_default();
                let routes = carried(result, &last, |id| {
                    horizon_launcher::browser::java::is_enabled(&home, id)
                });
                *memo = Some(RouteMemo {
                    home,
                    base: judged,
                    key,
                    routes,
                    pending: false,
                });
                drop(memo);
                cx.notify();
            });
        })
        .detach();
        last
    }

    /// What the chip and menu of native mod `mod_id` say: its glyph and colour, a headline and why,
    /// using the per-render [`NativeRowSnapshot`] instead of re-reading disk fingerprints per row.
    pub(super) fn route_facts_in(
        &self,
        mod_id: &str,
        snapshot: &NativeRowSnapshot,
    ) -> Option<RouteFacts> {
        let pal = Pal::of(&self.theme);
        let instance = self.selected_instance()?;
        let state = snapshot.state?;
        let busy = self.native_step.is_some();
        let building = busy && self.native_for.as_deref() == Some(instance.id.as_str());
        let mine = self.native_for.as_deref() == Some(instance.id.as_str());
        let stop = self.worlds_stop(mine);
        let route = snapshot
            .routes
            .mods
            .iter()
            .find(|(id, _)| id == mod_id)
            .map(|(_, r)| r)?;
        let (glyph, color, headline, reason): (&str, Hsla, SharedString, String) = if building {
            (
                "refresh",
                pal.accent,
                tr("Building").into(),
                tr("The build is running. Cancel it from the card above.").to_string(),
            )
        } else if busy {
            (
                "refresh",
                pal.muted,
                tr("Another build is running").into(),
                tr("This instance's build waits until it finishes.").to_string(),
            )
        } else if self
            .mods
            .unbuilt
            .as_ref()
            .is_some_and(|(of, ids)| of == &instance.id && ids.iter().any(|id| id == mod_id))
        {
            // Its fit was only a prediction: the compile said otherwise, until the next build.
            (
                "information-circle",
                pal.warn,
                native_mods::fit::didnt_build_headline(mod_id).into(),
                if stop.is_some() {
                    native_mods::fit::did_not_build_pending(mod_id)
                } else {
                    native_mods::fit::did_not_build_last(mod_id)
                },
            )
        } else if state == State::UpToDate {
            (
                "tick-02",
                pal.success,
                tr("Nothing to build").into(),
                if self
                    .version_of(instance)
                    .and_then(|version| self.native_build_of(version))
                    .is_some_and(|build| build.renamed.iter().any(|id| id == mod_id))
                {
                    tr("Made for an earlier Nightly, adjusted to this one.").to_string()
                } else {
                    tr("Your game already has this mod.").to_string()
                },
            )
        } else {
            match route {
                Route::Invalid { reason } => ("information-circle", pal.warn, tr("Needs attention").into(), reason.clone()),
                Route::Prebuilt => (
                    "flash",
                    pal.accent,
                    tr("Needs no build by itself").into(),
                    tr("This mod uses the game as it ships, so Horizon can start without building when every enabled mod is like this.").to_string(),
                ),
                // Made for another build: it fits this one, and the build compiles it as usual.
                Route::Fits { line } => ("tick-02", pal.success, tr("Fits this game").into(), line.clone()),
                Route::Untested { line } => ("information-circle", pal.accent, native_mods::fit::untested().into(), line.clone()),
                // It stays installed; the build leaves it out and says so.
                Route::Unfit {
                    headline,
                    line,
                    actions,
                    pending_actions,
                } => (
                    "information-circle",
                    pal.warn,
                    headline.clone().into(),
                    match stop.filter(|stake| stake.mods.iter().any(|id| id == mod_id)) {
                        Some(_) => format!("{line}\n{pending_actions}"),
                        None => format!("{line}\n{actions}"),
                    },
                ),
            }
        };
        Some(RouteFacts {
            glyph,
            color,
            headline,
            reason,
        })
    }

    /// The chip that says how `mod_id` reaches the game, with its menu when open, using the
    /// per-render [`NativeRowSnapshot`].
    pub(super) fn route_chip_in(
        &self,
        mod_id: &str,
        snapshot: &NativeRowSnapshot,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let t = self.theme;
        let facts = self.route_facts_in(mod_id, snapshot)?;
        let (glyph, color) = (facts.glyph, facts.color);
        let open = self.mods.route_open.as_deref() == Some(mod_id);
        let id = mod_id.to_owned();
        let chip = crate::keyboard(
            div()
                .id(SharedString::from(format!("route-{mod_id}")))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(28.))
                .rounded(px(8.))
                .bg(color.opacity(if open { 0.24 } else { 0.14 }))
                .cursor_pointer()
                .child(ui::icon(glyph, 16., color)),
            &t,
        )
        .on_click(cx.listener({
            let id = id.clone();
            move |this, _: &ClickEvent, _, cx| {
                this.mods.route_open = match this.mods.route_open.as_deref() {
                    Some(open) if open == id => None,
                    _ => Some(id.clone()),
                };
                cx.notify();
            }
        }));
        let chip = crate::a11y::control(
            SharedString::from(format!("route-{mod_id}")),
            chip,
            gpui::Role::Button,
            facts.headline.clone(),
        );
        let mut wrap = div().relative().flex_none().child(chip);
        if open {
            wrap = wrap.child(
                gpui::deferred(
                    div().absolute().top(px(34.)).right_0().child(
                        gpui::anchored()
                            .anchor(gpui::Anchor::TopRight)
                            .child(self.route_menu(mod_id, &facts, cx)),
                    ),
                )
                .with_priority(1),
            );
        }
        Some(wrap.into_any_element())
    }

    /// The menu under a native mod's chip (or its status in the glass look): the headline and
    /// why, then what can be done about it.
    pub(super) fn route_menu(
        &self,
        mod_id: &str,
        facts: &RouteFacts,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let pal = Pal::of(&t);
        let (headline, reason) = (facts.headline.clone(), facts.reason.clone());
        let instance = self.selected_instance().map(|i| i.id.clone());
        let state = self
            .selected_instance()
            .and_then(|i| self.native_state_of(i, cx))
            .unwrap_or(State::NoMods);
        let busy = self.native_step.is_some();
        let mine = self.native_for.is_some() && self.native_for == instance;
        let stop = self.worlds_stop(mine);
        let id = mod_id.to_owned();
        let home = self.mods.home();
        // A mod the stop names is decided on the panel: turning it off here would skip the
        // backup that keeps its worlds' content.
        let named = self.stop_names(mod_id);
        let off = {
            let id = id.clone();
            ui::menu_item(
                "route-off",
                trf("Turn off {mod}", &[("mod", mod_id)]).into(),
                if named {
                    tr("Choose what to do about your worlds first").to_string()
                } else {
                    tr("Keeps the file, leaves it out of the game").to_string()
                },
                busy || named,
                &t,
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if this.native_step.is_some() || named {
                    return;
                }
                this.mods.message = horizon_launcher::browser::java::set_enabled(&home, &id, false)
                    .err()
                    .map(Err);
                this.mods.route_open = None;
                this.instance_mods_changed();
                cx.notify();
            }))
        };
        let worlds_pending = stop.is_some();
        let build_now = ui::menu_item(
            "route-build",
            tr("Build now").into(),
            if worlds_pending {
                tr("Choose what to do about your worlds first").to_string()
            } else {
                tr("Builds the game with your mods").to_string()
            },
            busy || state == State::NoMods || worlds_pending,
            &t,
        )
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            if this.native_step.is_some() || worlds_pending {
                return;
            }
            this.mods.route_open = None;
            if this.settings.native_mods_allowed_at.is_some() {
                this.build_native();
            } else {
                this.request_native_build_consent();
            }
            cx.notify();
        }));
        let log = ui::menu_item(
            "route-log",
            tr("Show last log").into(),
            tr("What the last build printed").to_string(),
            false,
            &t,
        )
        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            this.mods.route_open = None;
            this.native_log_open();
            cx.notify();
        }));
        let backing = if ui::light() {
            gpui::white().opacity(0.94)
        } else {
            ui::color(0x16112b).opacity(0.94)
        };
        // Native mods run as real code: until the player allows them, the menu offers the
        // trust notice (the glass rows have no button of their own for it).
        let allow = (t.glass && self.settings.native_mods_allowed_at.is_none()).then(|| {
            let named = self.native_mod_named(mod_id, None);
            ui::menu_item(
                "route-allow",
                tr("Allow native mods").into(),
                tr("Native mods have access to your computer.").to_string(),
                false,
                &t,
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.mods.route_open = None;
                this.pending_consent = Some(PendingConsent::Local(named.clone()));
                cx.notify();
            }))
        });
        let menu = ui::popover(280.)
            .bg(backing)
            .id("route-menu")
            .occlude()
            .on_mouse_down_out(cx.listener(|this, _: &MouseDownEvent, _, cx| {
                this.mods.route_open = None;
                cx.notify();
            }))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .px(px(12.))
                    .py(px(8.))
                    .child(
                        text_in(14., pal.ink)
                            .font_weight(FontWeight::MEDIUM)
                            .child(headline),
                    )
                    .children(reason.split('\n').map(|paragraph| {
                        text_in(12., pal.muted)
                            .pb(px(4.))
                            .child(paragraph.to_owned())
                    })),
            )
            .child(off)
            .child(build_now)
            .child(log)
            .children(allow);
        menu
    }

    /// Declared game internals beside the mod's route.
    pub(super) fn internals_chip(&self, file: &str, paths: &[String]) -> Option<Stateful<Div>> {
        if paths.is_empty() {
            return None;
        }
        let pal = Pal::of(&self.theme);
        let paths = paths.to_vec();
        let count = paths.len().to_string();
        let background = self.theme.well;
        Some(
            div()
                .id(SharedString::from(format!("internals-{file}")))
                .flex()
                .flex_none()
                .items_center()
                .h(px(18.))
                .px(px(7.))
                .rounded_full()
                .bg(pal.faint)
                .child(
                    text_in(11., pal.muted)
                        .child(trf("Uses game internals ({count})", &[("count", &count)])),
                )
                .tooltip(move |_, cx| {
                    cx.new(|_| NoteTooltip {
                        lines: paths.clone(),
                        ink: pal.ink,
                        background,
                    })
                    .into()
                }),
        )
    }

    /// `control` with `reason` shown on hover: how a disabled control says why.
    pub(super) fn with_reason(&self, control: Stateful<Div>, reason: &str) -> Stateful<Div> {
        let ink = Pal::of(&self.theme).ink;
        let background = self.theme.well;
        let reason = reason.to_owned();
        control.tooltip(move |_, cx| {
            cx.new(|_| NoteTooltip {
                lines: vec![reason.clone()],
                ink,
                background,
            })
            .into()
        })
    }

    /// The kind badge beside a mod's name.
    pub(super) fn kind_badge(&self, kind: ModKind) -> Stateful<Div> {
        let pal = Pal::of(&self.theme);
        let badge = div()
            .id(SharedString::from(format!("kind-{}", kind.label())))
            .flex()
            .flex_none()
            .items_center()
            .h(px(18.))
            .px(px(7.))
            .rounded_full()
            .bg(pal.faint)
            .child(text_in(11., pal.muted).child(kind.label()));
        self.with_reason(badge, kind.hint())
    }
}

/// A tooltip of text lines: a mod's declared internals, or why a control is disabled.
struct NoteTooltip {
    lines: Vec<String>,
    ink: Hsla,
    background: Hsla,
}

impl Render for NoteTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .p(px(8.))
            .rounded(px(8.))
            .bg(self.background)
            .children(
                self.lines
                    .iter()
                    .map(|path| text_in(12., self.ink).child(path.clone())),
            )
    }
}

/// Text at `size` px in `color`, in the look's face.
fn text_in(size: f32, color: Hsla) -> Div {
    div()
        .font_family(horizon_theme::glass::FONT)
        .text_size(px(size))
        .line_height(px((size * 1.4).round()))
        .text_color(color)
}

/// Whether `failed`, the last build asked for, was instance `id`'s update `to`.
fn failed_update(
    failed: Option<&(String, Option<String>, native_mods::BackUp)>,
    id: &str,
    to: Option<&str>,
) -> bool {
    failed
        .is_some_and(|(instance, base, _)| instance == id && to.is_some() && base.as_deref() == to)
}

/// Takes the mod file at `path` out of `home`, with what tracks that file and nothing else. A
/// file nothing installed goes to the trash, so a wrong click can be undone.
fn remove_mod_file(home: &std::path::Path, path: &std::path::Path) -> Result<(), String> {
    use horizon_launcher::{browser, desktop_seams, github_mods};
    let _lock = browser::try_lock_home(home)
        .ok_or_else(|| tr("Wait for the current operation to finish.").to_string())?;
    let is_it = |file: &str| home.join(file) == path;
    let list = browser::installed::Installed::load(home)?;
    if let Some(entry) = list.entries.iter().find(|e| is_it(&e.file)) {
        return browser::installed::remove_file(home, &entry.file).map(drop);
    }
    let from_github = native_status::untracked(home)
        .into_iter()
        .find(|row| is_it(&row.file) && row.origin.is_some());
    match from_github {
        Some(row) => github_mods::remove_installed(home, &row),
        None => desktop_seams::to_trash(path),
    }
}

#[cfg(test)]
mod native_state_tests {
    use super::*;

    /// #28585: the card said "Preparing your mods" at 15% for the whole compile.
    #[test]
    fn compiling_mods_says_so_and_moves_with_cargo() {
        let bar = |line: &str| match native_mods::parse_cargo(line)[..] {
            [native_mods::Cargo::Progress(done, total)] => {
                native_mods::Step::PrebuiltMods(Some((done, total)))
            }
            ref other => panic!("{other:?}"),
        };
        let steps = [
            native_mods::Step::PrebuiltMods(None),
            bar("    Building [       ] 0/4: a"),
            bar("    Building [===>   ] 2/4: b, c"),
            bar("    Building [======>] 4/4"),
        ];
        assert!(steps.iter().all(|step| step.shown() == "Building mods"));
        // No number before cargo gives one, then its share of the Build stage.
        assert_eq!(
            steps.map(|step| percent(Some(step.progress()))),
            [None, Some(15), Some(55), Some(95)]
        );
    }

    #[test]
    fn a_late_build_status_cannot_replace_the_selected_instances_status() {
        let current = Rc::<str>::from("second");
        let mut memo = NativeStateMemo {
            key: current.clone(),
            ..Default::default()
        };
        assert!(!memo.finish(&"first".into(), State::NotBuilt, vec!["old-mod".into()]));
        assert_eq!(memo.state, None);
        assert!(memo.unbuilt.is_empty());
        assert!(memo.finish(&current, State::UpToDate, vec![]));
        assert_eq!(memo.state, Some(State::UpToDate));
    }

    #[test]
    fn a_late_scan_cannot_replace_a_new_scan_of_the_same_fingerprint() {
        let old = Rc::<str>::from("same");
        let current = Rc::<str>::from("same");
        let mut memo = NativeStateMemo {
            key: current.clone(),
            ..Default::default()
        };
        assert!(memo.finish(&current, State::NotBuilt, vec!["mod".into()]));
        assert!(!memo.finish(&old, State::UpToDate, vec![]));
        assert_eq!(memo.state, Some(State::NotBuilt));
        assert_eq!(memo.mod_unbuilt("mod"), Some(true));
    }

    #[test]
    fn the_stay_choice_names_the_playing_build_only_when_it_differs() {
        // #24311: staying keeps the build the instance plays now, said by
        // name; when that is the stopped build itself (or unknown), the
        // plain don't-build choice remains.
        let label = crate::Launcher::stay_choice_label("nightly-2026.12.6", "nightly-2026.12.13");
        assert!(label.starts_with("Stay on "), "{label}");
        assert_eq!(
            crate::Launcher::stay_choice_label("nightly-2026.12.13", "nightly-2026.12.13"),
            native_mods::fit::dont_build()
        );
        assert_eq!(
            crate::Launcher::stay_choice_label("", "nightly-2026.12.13"),
            native_mods::fit::dont_build()
        );
    }

    fn routes_of(ids: &[&str]) -> native_mods::Routes {
        native_mods::Routes {
            mods: (ids.iter())
                .map(|id| (id.to_string(), Route::Prebuilt))
                .collect(),
            unavailable: None,
        }
    }

    #[test]
    fn cached_routes_belong_to_one_folder_and_game_build() {
        let memo = RouteMemo {
            home: "home".into(),
            base: Some("26.3".into()),
            key: String::new(),
            routes: routes_of(&["a"]),
            pending: false,
        };
        let home = std::path::Path::new("home");
        assert_eq!(memo.routes_for(home, Some("26.3")), routes_of(&["a"]));
        assert_eq!(memo.routes_for(home, Some("26.4")), routes_of(&[]));
    }

    #[test]
    fn a_failed_read_keeps_only_the_routes_of_mods_that_are_off() {
        let last = routes_of(&["on", "off"]);
        let kept = carried(Err("unreadable".into()), &last, |id| id == "on");
        assert_eq!(kept, routes_of(&["off"]));
    }

    fn checking(last: Option<UpdateMemo>, move_: [&str; 3], key: &str) -> UpdateMemo {
        let [home, plays, to] = move_;
        UpdateMemo::checking(last, home.into(), plays.into(), to.into(), key.into())
    }

    #[test]
    fn a_new_update_check_keeps_only_what_was_said_of_the_same_folder_and_move() {
        let same = ["home", "native-a", "newer"];
        let carried = |next: [&str; 3]| {
            let mut ended = checking(None, same, "first");
            ended.finish(Err("why".into()));
            checking(Some(ended), next, "second").result
        };
        assert_eq!(carried(same), Some(Err("why".into())));
        assert_eq!(carried(["other", "native-a", "newer"]), None);
        assert_eq!(carried(["home", "native-b", "newer"]), None);
        assert_eq!(carried(["home", "native-a", "newest"]), None);
    }

    #[test]
    fn a_mod_status_is_pending_until_the_scan_finishes() {
        let mut memo = NativeStateMemo::default();
        let key = memo.key.clone();
        assert_eq!(memo.mod_unbuilt("ready"), None);
        assert!(memo.finish(&key, State::NotBuilt, vec!["unbuilt".into()]));
        assert_eq!(memo.mod_unbuilt("ready"), Some(false));
        assert_eq!(memo.mod_unbuilt("unbuilt"), Some(true));
    }

    #[test]
    fn native_row_snapshot_reports_unbuilt_and_invalid_routes() {
        let pending = NativeRowSnapshot::default();
        assert_eq!(pending.mod_unbuilt("fast-ore"), None);
        assert!(!pending.route_is_invalid("fast-ore"));

        let snap = NativeRowSnapshot {
            state: Some(State::Outdated),
            unbuilt: vec!["fast-ore".into()],
            routes: native_mods::Routes {
                mods: vec![
                    ("fast-ore".into(), Route::Prebuilt),
                    (
                        "scripted".into(),
                        Route::Invalid {
                            reason: "build script".into(),
                        },
                    ),
                ],
                unavailable: None,
            },
        };
        assert_eq!(snap.mod_unbuilt("fast-ore"), Some(true));
        assert_eq!(snap.mod_unbuilt("scripted"), Some(false));
        assert!(!snap.route_is_invalid("fast-ore"));
        assert!(snap.route_is_invalid("scripted"));
    }

    /// A refused update says to look at its mods again, so its card stays there to look at.
    #[test]
    fn only_an_updates_own_failure_keeps_its_card() {
        let failed = |base: Option<&str>| {
            let base = base.map(str::to_owned);
            Some(("horizon".to_owned(), base, native_mods::BackUp::Ask))
        };
        let new = Some("nightly-2026-12-20-c666da0");
        assert!(failed_update(failed(new).as_ref(), "horizon", new));
        let old = Some("nightly-2026-12-13-7ec3f5b");
        assert!(!failed_update(failed(old).as_ref(), "horizon", new));
        assert!(!failed_update(failed(new).as_ref(), "other", new));
        assert!(!failed_update(failed(None).as_ref(), "horizon", None));
    }
}

#[cfg(all(test, debug_assertions))] // `debug_bounds`
mod update_card_tests {
    use super::*;
    use crate::instance_mods::tests::two_native_mods;

    const NEWER: &str = "nightly-2026-12-31-bbbbbbb";

    /// The selected instance plays a native build of an older Nightly than the newest installed.
    fn behind_a_newer_nightly() {
        let install = |tag: &str| {
            let dir = crate::backend::version_dir(tag);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(".installed"), "").unwrap();
            dir
        };
        install(NEWER);
        let commit = "a".repeat(40);
        std::fs::write(
            install("native-demo").join("native-mods.json"),
            format!(
                r#"{{"base":"nightly-2026-12-30-aaaaaaa","horizon":"{commit}","target":"client"}}"#
            ),
        )
        .unwrap();
        instances::pin_installed_version(&instances::selected().id, Some("native-demo")).unwrap();
    }

    fn a_plan() -> native_mods::UpdateCheck {
        native_mods::UpdateCheck {
            to: NEWER.into(),
            summary: "All 2 of your native mods fit it.".into(),
            // With Try again on the card too.
            retry: true,
            worlds: Vec::new(),
            agreed: native_mods::BackUp::Ask,
            along: None,
            notes: Vec::new(),
        }
    }

    /// Clicks what is drawn at `at` without running the queued work, which `simulate_click`
    /// does between the press and the release. The window is drawn again in between, as a
    /// click needs.
    fn click(cx: &mut gpui::VisualTestContext, at: gpui::Point<gpui::Pixels>) {
        let button = gpui::MouseButton::Left;
        cx.update(|window, cx| {
            let down = gpui::MouseDownEvent {
                position: at,
                button,
                click_count: 1,
                ..Default::default()
            };
            window.dispatch_event(gpui::PlatformInput::MouseDown(down), cx);
        });
        cx.update(|window, cx| {
            let up = gpui::MouseUpEvent {
                position: at,
                button,
                click_count: 1,
                ..Default::default()
            };
            window.dispatch_event(gpui::PlatformInput::MouseUp(up), cx);
        });
    }

    /// A failed build clears the card's memo, and the next draw asks again about the same mods:
    /// the check it replaced must not answer in its place.
    #[gpui::test]
    fn a_replaced_update_check_delivers_nothing(cx: &mut gpui::TestAppContext) {
        const CHILD: &str = "HORIZON_REPLACED_UPDATE_CHECK_TEST";
        if std::env::var_os(CHILD).is_none() {
            crate::launcher_messages::tests::run_status_test(
                "build_mode::update_card_tests::a_replaced_update_check_delivers_nothing",
                CHILD,
                "Player",
            );
            return;
        }
        let sdk = tempfile::tempdir().unwrap();
        std::env::set_var("HORIZON_DIST", "offline");
        std::env::set_var("HORIZON_SDK_BASE", sdk.path());
        std::env::set_var("HORIZON_LAUNCHER_PAGE", "instance-mods");
        two_native_mods();
        behind_a_newer_nightly();
        let (launcher, cx) = cx.add_window_view(Launcher::new);
        cx.run_until_parked();
        // Cleared and drawn again: a check is queued, not run.
        launcher.update(cx, |this, cx| {
            this.mods.native_update.borrow_mut().take();
            cx.notify();
        });
        // A newer check of the same mods takes its place before it ends.
        launcher.update(cx, |this, _| {
            let mut memo = this.mods.native_update.borrow_mut();
            let older = memo.take().expect("the draw started a check");
            assert!(older.pending);
            let (home, plays) = (older.home.clone(), older.plays.clone());
            let (to, key) = (older.to.clone(), older.key.clone());
            *memo = Some(UpdateMemo::checking(Some(older), home, plays, to, key));
        });
        cx.run_until_parked();
        launcher.update(cx, |this, _| {
            let memo = this.mods.native_update.borrow();
            let memo = memo.as_ref().unwrap();
            assert!(memo.pending, "the replaced check answered");
        });
    }

    #[gpui::test]
    fn a_switch_keeps_the_update_card_while_the_mods_are_checked_again(
        cx: &mut gpui::TestAppContext,
    ) {
        const CHILD: &str = "HORIZON_SWITCH_UPDATE_CARD_TEST";
        if std::env::var_os(CHILD).is_none() {
            crate::launcher_messages::tests::run_status_test(
                "build_mode::update_card_tests::a_switch_keeps_the_update_card_while_the_mods_are_checked_again",
                CHILD,
                "Player",
            );
            return;
        }
        // No network: a check ends at once, saying why it has no plan.
        let sdk = tempfile::tempdir().unwrap();
        std::env::set_var("HORIZON_DIST", "offline");
        std::env::set_var("HORIZON_SDK_BASE", sdk.path());
        // Not the specimen page the harness opens on: the Installed mods tab.
        std::env::set_var("HORIZON_LAUNCHER_PAGE", "instance-mods");
        two_native_mods();
        behind_a_newer_nightly();
        // The first run's data question would cover the page and take the clicks.
        telemetry::answer(horizon_telemetry::Choices::NONE).unwrap();
        let (launcher, cx) = cx.add_window_view(Launcher::new);
        cx.run_until_parked();
        // Stands in for a check that found a plan.
        let home = launcher.update(cx, |this, cx| {
            let mut memo = this.mods.native_update.borrow_mut();
            memo.as_mut().expect("the mods were checked").result = Some(Ok(a_plan()));
            cx.notify();
            this.mods.home()
        });
        assert!(cx.debug_bounds("native-update-take-face").is_some());

        let before = native_status::fingerprint(&home, None);
        horizon_launcher::browser::java::set_enabled(&home, "second", false).unwrap();
        // The window reads the folder's fingerprint again after a moment, on its own thread:
        // the new check stays queued until the test runs it.
        let changed = (0..50).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(100));
            native_status::fingerprint(&home, None) != before
        });
        assert!(changed, "the switch never reached the fingerprint");
        launcher.update(cx, |_, cx| cx.notify());

        let at = |cx: &mut gpui::VisualTestContext, face| {
            cx.debug_bounds(face)
                .expect("the card stays while the mods are checked again")
                .center()
        };
        let stay = at(cx, "native-update-stay-face");
        click(cx, stay);
        assert_eq!(instances::selected().held.stayed, None, "Stay was taken");
        let take = at(cx, "native-update-take-face");
        click(cx, take);
        launcher.update(cx, |this, _| {
            assert!(this.native_failed_request.is_none(), "Update was taken");
        });
        let retry = at(cx, "native-update-retry-face");
        click(cx, retry);
        at(cx, "native-update-take-face");

        // The new answer replaces the old one, and can be acted on.
        cx.run_until_parked();
        assert!(cx.debug_bounds("native-update-take-face").is_none());
        let retry = cx.debug_bounds("native-update-retry-face").unwrap();
        click(cx, retry.center());
        assert!(cx.debug_bounds("native-update-retry-face").is_none());
    }
}
