//! "Add from GitHub" on the Mods page: a link to a repository, release, tag, branch or commit,
//! resolved to an exact release file or commit (`horizon_launcher::github_mods`), shown with the
//! plain warning and a link to the exact source, and installed only after the player says they
//! trust it. Mods installed that way list where they came from, with "Check for updates".
use super::line_edit::{self, Key, LineEdit};
use super::*;
use horizon_launcher::github_mods::{self, Origin, Packed, Plan as GithubPlan, Resolved};
use std::path::{Path, PathBuf};
use std::sync::Arc;

enum Event {
    /// A link (or an update check for a mod id) resolved.
    Resolved(Result<Resolved, String>, Option<String>),
    /// The mods of a source, fetched and checked, when there is a choice to make.
    Fetched(Resolved, Result<Vec<Packed>, String>),
    /// The chosen mods fetched and checked, what else they require, and the home it is for.
    Planned(Resolved, Vec<Packed>, GithubPlan, PathBuf),
    Installed(Result<String, String>),
}

enum Stage {
    Idle,
    Working(String),
    /// The warning and the source link, before anything is downloaded. `only`: the mod an update
    /// is for.
    Review(Resolved, Option<String>),
    Pick(Resolved, Vec<Packed>),
    /// The chosen mods, the exact additional versions their requirements resolve to, and the
    /// home the plan was built for (approval is refused once it changes).
    Plan(Resolved, Vec<Packed>, GithubPlan, PathBuf),
}

pub(super) struct Github {
    text: LineEdit,
    focus: FocusHandle,
    focused: bool,
    stage: Stage,
    message: Option<Result<String, String>>,
    /// The mods installed from GitHub in `home`, and what the last update check found for each.
    home: Option<PathBuf>,
    newer: std::collections::HashMap<String, Arc<Resolved>>,
    pub(super) confirm_remove: Option<String>,
    tx: Sender<Event>,
    rx: Receiver<Event>,
}

impl Github {
    pub(super) fn new(cx: &mut App) -> Self {
        let (tx, rx) = channel();
        Self {
            text: LineEdit::new(String::new(), 300, 40),
            focus: cx.focus_handle().tab_index(0).tab_stop(true),
            focused: false,
            stage: Stage::Idle,
            message: None,
            home: None,
            newer: Default::default(),
            confirm_remove: None,
            tx,
            rx,
        }
    }

    pub(super) fn note_focus(&mut self, window: &Window) {
        self.focused = self.focus.is_focused(window);
    }

    pub(super) fn busy(&self) -> bool {
        matches!(self.stage, Stage::Working(_))
    }

    fn reread(&mut self, home: &Path) {
        self.home = Some(home.to_owned());
    }
}

/// What the player is told once the GitHub mods and what their plan took are installed.
fn installed_message(found: &Resolved, done: &[Origin], plan: &GithubPlan) -> String {
    let names: Vec<String> = done
        .iter()
        .map(|o| format!("{} {}", o.id, o.version))
        .collect();
    let mut message = trf(
        "Installed {mods} from GitHub ({source}). Build it on the Mods page.",
        &[("mods", &names.join(", ")), ("source", &found.label())],
    );
    if !plan.install.is_empty() {
        let deps: Vec<String> = plan
            .install
            .iter()
            .map(|d| format!("{} {}", d.id, d.version))
            .collect();
        message.push(' ');
        message.push_str(&trf(
            "Also installed from the Horizon registry: {deps}",
            &[("deps", &deps.join(", "))],
        ));
    }
    if !plan.enable.is_empty() {
        let mods: Vec<String> = plan
            .enable
            .iter()
            .map(|d| format!("{} {}", d.id, d.version))
            .collect();
        message.push(' ');
        message.push_str(&trf("Turned on: {mods}", &[("mods", &mods.join(", "))]));
    }
    message
}

/// Resolves what `chosen` requires and installs it with its plan, or hands the plan back for
/// approval when it installs or turns on anything beyond the chosen mods. The chosen packages
/// keep their files alive while the player reviews the plan.
fn planned_or_installed(
    home: &Path,
    found: &Resolved,
    chosen: Vec<Packed>,
) -> Result<Event, String> {
    let plan = github_mods::plan_for(home, &chosen)?;
    if plan.needs_approval() {
        return Ok(Event::Planned(found.clone(), chosen, plan, home.to_owned()));
    }
    let done = github_mods::install_planned(home, found, &chosen, &plan, &|_, _| {})?;
    Ok(Event::Installed(Ok(installed_message(found, &done, &plan))))
}

impl Launcher {
    pub(super) fn github_tick(&mut self) -> bool {
        let mut changed = false;
        while let Ok(event) = self.github.rx.try_recv() {
            changed = true;
            match event {
                Event::Resolved(Err(e), _) => {
                    self.github.stage = Stage::Idle;
                    self.github.message = Some(Err(e));
                }
                Event::Resolved(Ok(found), None) => self.github.stage = Stage::Review(found, None),
                Event::Resolved(Ok(found), Some(id)) => {
                    self.github.stage = Stage::Idle;
                    let have = github_mods::origin(&self.mods.home(), &id);
                    if have
                        .as_ref()
                        .is_some_and(|o| github_mods::is_update(o, &found))
                    {
                        self.github.newer.insert(id, Arc::new(found));
                    } else {
                        self.github.message = Some(Ok(trf("{id} is up to date.", &[("id", &id)])));
                    }
                }
                Event::Fetched(found, Ok(mods)) => self.github.stage = Stage::Pick(found, mods),
                Event::Planned(found, chosen, plan, home) => {
                    self.github.stage = Stage::Plan(found, chosen, plan, home)
                }
                Event::Fetched(_, Err(e)) => {
                    self.github.stage = Stage::Idle;
                    self.github.message = Some(Err(e));
                }
                Event::Installed(result) => {
                    self.github.stage = Stage::Idle;
                    if result.is_ok() {
                        self.github.text.set(String::new());
                        self.github.newer.clear();
                    }
                    self.instance_mods_changed();
                    self.github.message = Some(result);
                    let home = self.mods.home();
                    self.github.reread(&home);
                }
            }
        }
        changed
    }

    /// Resolves what the field holds, through GitHub's API on a thread.
    fn github_resolve(&mut self, link: github_mods::Link, update_of: Option<String>) {
        if self.github.busy() {
            return;
        }
        self.github.message = None;
        self.github.stage = Stage::Working(trf(
            "Asking GitHub about {owner}/{repo}…",
            &[("owner", &link.owner), ("repo", &link.repo)],
        ));
        let tx = self.github.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Event::Resolved(
                github_mods::resolve(&link, &github_mods::api),
                update_of,
            ));
        });
    }

    fn github_add(&mut self) {
        match github_mods::parse(self.github.text.text()) {
            Ok(link) => self.github_resolve(link, None),
            Err(e) => self.github.message = Some(Err(e)),
        }
    }

    /// Downloads and checks what the player agreed to; installs it unless there is a choice.
    pub(super) fn github_install(&mut self, found: Resolved, only: Option<String>) {
        if self.settings.native_mods_allowed_at.is_none() {
            self.pending_consent = Some(PendingConsent::Github(found, only));
            return;
        }
        self.github.stage =
            Stage::Working(trf("Downloading {source}…", &[("source", &found.label())]));
        let tx = self.github.tx.clone();
        let home = self.mods.home();
        std::thread::spawn(move || {
            let fetched = github_mods::fetch(&found, only.as_deref());
            let event = match fetched {
                Ok(mods) if mods.len() == 1 || only.is_some() => {
                    match github_mods::choose(&mods, only.as_deref(), false) {
                        Ok(chosen) => {
                            let chosen: Vec<Packed> = chosen.into_iter().cloned().collect();
                            planned_or_installed(&home, &found, chosen)
                                .unwrap_or_else(|e| Event::Installed(Err(e)))
                        }
                        Err(e) => Event::Installed(Err(e)),
                    }
                }
                other => Event::Fetched(found.clone(), other),
            };
            let _ = tx.send(event);
        });
    }

    fn github_pick(&mut self, found: Resolved, mods: Vec<Packed>, id: Option<String>) {
        self.github.stage = Stage::Working(tr("Checking required mods…").into());
        let home = self.mods.home();
        let tx = self.github.tx.clone();
        std::thread::spawn(move || {
            let event = match github_mods::choose(&mods, id.as_deref(), id.is_none()) {
                Ok(chosen) => {
                    let chosen: Vec<Packed> = chosen.into_iter().cloned().collect();
                    planned_or_installed(&home, &found, chosen)
                        .unwrap_or_else(|e| Event::Installed(Err(e)))
                }
                Err(e) => Event::Installed(Err(e)),
            };
            let _ = tx.send(event);
        });
    }

    /// Commits an approved plan: the registry mods it installs (checked again under their
    /// pins), the installed mods it turns on and the chosen GitHub mods, all or nothing.
    fn github_approve(
        &mut self,
        found: Resolved,
        chosen: Vec<Packed>,
        plan: GithubPlan,
        plan_home: PathBuf,
    ) {
        // The plan names exact versions for the instance it was built for: approving it in
        // another instance would install into one and describe the other.
        if plan_home != self.mods.home() {
            self.github.stage = Stage::Idle;
            self.github.message = Some(Err(tr(
                "The instance changed since this plan was made. Start again.",
            )
            .into()));
            return;
        }
        self.github.stage = Stage::Working(tr("Installing…").into());
        let home = self.mods.home();
        let tx = self.github.tx.clone();
        std::thread::spawn(move || {
            let done = github_mods::install_planned(&home, &found, &chosen, &plan, &|_, _| {});
            let event = Event::Installed(
                done.map(|installed| installed_message(&found, &installed, &plan)),
            );
            let _ = tx.send(event);
        });
    }

    fn github_field(&mut self, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = self.theme;
        let focused = self.github.focused;
        let field = div()
            .id("github-link")
            .track_focus(&self.github.focus)
            .child(crate::pad_nav::field(&self.github.focus))
            .flex()
            .items_center()
            .gap(px(10.))
            .w(px(460.))
            .h(px(theme::FIELD + 4.))
            .px(px(12.))
            .overflow_hidden()
            .bg(if focused {
                t.accent.opacity(0.12)
            } else {
                t.well
            })
            .text_size(px(theme::UI.px))
            .cursor_text()
            .child(line_edit::content(
                &self.github.text,
                &t,
                focused,
                false,
                false,
                "https://github.com/owner/repo",
            ))
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                window.focus(&this.github.focus, cx);
                cx.notify();
            }))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                match line_edit::handle(&mut this.github.text, ev, cx) {
                    Key::Enter => this.github_add(),
                    Key::Escape => window.blur(cx),
                    Key::Pass => return,
                    _ => {}
                }
                cx.stop_propagation();
                cx.notify();
            }));
        line_edit::mouse(field, cx, |this| &mut this.github.text)
    }

    /// The Add from GitHub panel. Installed mods share the main list.
    pub(super) fn github_panel(&mut self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let home = self.mods.home();
        if self.github.home.as_deref() != Some(home.as_path()) {
            self.github.reread(&home);
            self.github.newer.clear();
        }
        let busy = self.github.busy();
        let mut add = button("github-add", "Add from GitHub", Kind::Secondary, &t);
        add = match busy {
            true => disabled(add),
            false => add.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.github_add();
                cx.notify();
            })),
        };
        let mut panel = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(caps(tr("Add a native mod from GitHub")).text_color(t.muted))
            .child(
                text(theme::CAPTION).text_color(t.muted).child(
                    tr("A link to a repository (its latest release), a release, a branch or tag, or a commit. The launcher installs one exact release file or commit, never a branch that moves."),
                ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(12.))
                    .child(self.github_field(cx))
                    .child(add),
            );
        match std::mem::replace(&mut self.github.stage, Stage::Idle) {
            Stage::Idle => {}
            Stage::Working(line) => {
                self.github.stage = Stage::Working(line.clone());
                panel = panel.child(text(theme::CAPTION).text_color(t.ink_soft).child(line));
            }
            Stage::Review(found, only) => {
                panel = panel.child(self.github_review(&found, only.clone(), cx));
                self.github.stage = Stage::Review(found, only);
            }
            Stage::Pick(found, mods) => {
                panel = panel.child(self.github_choice(&found, &mods, cx));
                self.github.stage = Stage::Pick(found, mods);
            }
            Stage::Plan(found, chosen, plan, home) => {
                panel = panel.child(self.github_plan(&found, &chosen, &plan, &home, cx));
                self.github.stage = Stage::Plan(found, chosen, plan, home);
            }
        }
        match &self.github.message {
            Some(Ok(done)) => {
                panel = panel.child(plate(&t).p(px(12.)).text_color(t.ink).child(done.clone()))
            }
            Some(Err(e)) => panel = panel.child(notice(e.clone(), &t)),
            None => {}
        }
        panel
    }

    /// The warning, the exact source, and the only way forward: saying they trust it.
    fn github_review(&self, found: &Resolved, only: Option<String>, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let what = match (found.assets.as_slice(), only.as_deref()) {
            ([], _) => trf(
                "The source at commit {commit}.",
                &[("commit", &found.commit)],
            ),
            ([asset], _) => trf(
                "The release file {file} ({source}).",
                &[("file", &asset.name), ("source", &found.label())],
            ),
            (assets, Some(id)) if assets.len() > 3 => trf(
                "Check {count} release files from {source} for a native mod matching {id}.",
                &[
                    ("source", &found.label()),
                    ("count", &assets.len().to_string()),
                    ("id", id),
                ],
            ),
            (assets, _) if assets.len() > 3 => trf(
                "Check {count} release files from {source} and install the first native mod.",
                &[
                    ("source", &found.label()),
                    ("count", &assets.len().to_string()),
                ],
            ),
            (assets, _) => {
                let files = assets
                    .iter()
                    .map(|asset| asset.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                trf(
                    "Release files to check for a native mod: {files} ({source}).",
                    &[("source", &found.label()), ("files", &files)],
                )
            }
        };
        let (url, open) = (found.source_url(), found.source_url());
        let install = found.clone();
        plate(&t)
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(16.))
            .text_size(px(theme::UI.px))
            .text_color(t.ink)
            .child(caps(tr("Not reviewed by the Horizon registry")).text_color(t.danger))
            .child(what)
            .child(
                tr("Native mods run with full access to this computer. Read the source before you install it."),
            )
            .child(text(theme::CAPTION).font_family(theme::MONO).text_color(t.ink_soft).child(url))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(
                        button("github-source", "Open the source", Kind::Secondary, &t)
                            .on_click(move |_, _, cx| cx.open_url(&open)),
                    )
                    .child(
                        button("github-trust", "I read it and trust it: install", Kind::Primary, &t)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.github_install(install.clone(), only.clone());
                                cx.notify();
                            })),
                    )
                    .child(
                        button("github-cancel", "Cancel", Kind::Ghost, &t).on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| {
                                this.github.stage = Stage::Idle;
                                cx.notify();
                            },
                        )),
                    ),
            )
    }

    /// A source with several mods: one, or all.
    fn github_choice(&self, found: &Resolved, mods: &[Packed], cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let mut buttons = div().flex().flex_wrap().gap(px(8.));
        for (i, p) in mods.iter().enumerate() {
            let (found, all, id) = (found.clone(), mods.to_vec(), p.id.clone());
            buttons = buttons.child(
                button(
                    SharedString::from(format!("github-pick-{i}")),
                    format!("{} {}", p.id, p.version),
                    Kind::Secondary,
                    &t,
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.github_pick(found.clone(), all.clone(), Some(id.clone()));
                    cx.notify();
                })),
            );
        }
        let (every, listed) = (found.clone(), mods.to_vec());
        buttons = buttons.child(
            button("github-pick-all", "Install all", Kind::Primary, &t).on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    this.github_pick(every.clone(), listed.clone(), None);
                    cx.notify();
                },
            )),
        );
        plate(&t)
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(16.))
            .text_size(px(theme::UI.px))
            .text_color(t.ink)
            .child(trf(
                "{name} holds {count} mods. Install which?",
                &[("name", &found.name()), ("count", &mods.len().to_string())],
            ))
            .child(buttons)
    }

    /// The exact additional versions the chosen mods require, before anything is committed.
    fn github_plan(
        &self,
        found: &Resolved,
        chosen: &[Packed],
        plan: &GithubPlan,
        home: &Path,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mut lines = div().flex().flex_col().gap(px(2.));
        for dep in &plan.install {
            lines = lines.child(format!("{} {}", dep.id, dep.version));
        }
        if !plan.enable.is_empty() {
            let mods: Vec<String> = plan
                .enable
                .iter()
                .map(|d| format!("{} {}", d.id, d.version))
                .collect();
            lines = lines.child(trf("Turned on: {mods}", &[("mods", &mods.join(", "))]));
        }
        let (approve_found, approve_chosen, approve_plan, approve_home) = (
            found.clone(),
            chosen.to_vec(),
            plan.clone(),
            home.to_owned(),
        );
        plate(&t)
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(16.))
            .text_size(px(theme::UI.px))
            .text_color(t.ink)
            .child(caps(tr("Also required")).text_color(t.muted))
            .child(tr(
                "Checked before anything is committed. Everything installs together, or nothing does.",
            ))
            .child(lines)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(
                        button(
                            "github-plan-install",
                            "Install with its required mods",
                            Kind::Primary,
                            &t,
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.github_approve(
                                approve_found.clone(),
                                approve_chosen.clone(),
                                approve_plan.clone(),
                                approve_home.clone(),
                            );
                            cx.notify();
                        })),
                    )
                    .child(
                        button("github-plan-cancel", "Cancel", Kind::Ghost, &t).on_click(
                            cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.github.stage = Stage::Idle;
                                cx.notify();
                            }),
                        ),
                    ),
            )
    }

    /// GitHub-specific actions, shared by both installed-mod lists.
    pub(super) fn github_actions(&self, origin: &Origin, busy: bool, cx: &Context<Self>) -> Div {
        let t = self.theme;
        let id = origin.id.clone();
        let mut right = div().flex().flex_wrap().items_center().gap(px(8.));
        // Shared, not copied: a row renders every frame, and the click needs the exact
        // resolution this frame showed.
        let known = self
            .github
            .newer
            .get(&id)
            .filter(|_| self.github.home.as_deref() == Some(self.mods.home().as_path()));
        let main = match known {
            Some(latest) => {
                let (latest, only) = (latest.clone(), id.clone());
                button(
                    SharedString::from(format!("github-update-{id}")),
                    trf("Review {version}", &[("version", &latest.label())]),
                    Kind::Primary,
                    &t,
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.go(Page::Mods);
                    this.github.stage = Stage::Review((*latest).clone(), Some(only.clone()));
                    cx.notify();
                }))
            }
            None => {
                let (link, only) = (origin.follows(), id.clone());
                let check = button(
                    SharedString::from(format!("github-check-{id}")),
                    "Check for updates",
                    Kind::Secondary,
                    &t,
                );
                match busy {
                    true => disabled(check),
                    false => check.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.go(Page::Mods);
                        this.github_resolve(link.clone(), Some(only.clone()));
                        cx.notify();
                    })),
                }
            }
        };
        right = right.child(main);
        let url = origin.source_url();
        right = right.child(
            button(
                SharedString::from(format!("github-src-{id}")),
                "Source",
                Kind::Ghost,
                &t,
            )
            .on_click(move |_, _, cx| cx.open_url(&url)),
        );
        right
    }

    pub(super) fn native_mod_actions(
        &self,
        row: &native_status::Installed,
        mods_list: Option<&str>,
        busy: bool,
        cx: &Context<Self>,
    ) -> Div {
        let t = self.theme;
        let busy = busy || self.github.busy();
        let mut right = row.origin.as_ref().map_or_else(
            || div().flex().items_center().gap(px(8.)),
            |origin| self.github_actions(origin, busy, cx),
        );
        let on = match mods_list {
            Some(list) => horizon_launcher::browser::java::is_enabled_in(list, &row.id),
            None => horizon_launcher::browser::java::is_enabled(&self.mods.home(), &row.id),
        };
        let id = row.id.clone();
        let display_name = row.display_name().to_owned();
        // A mod the stop names is decided on the panel: turning it off here would skip the
        // backup that keeps its worlds' content.
        let named = self.stop_names(&id);
        let reason = tr("Choose what to do about your worlds first");
        // A wasm or content `.hmod` copied into `horizon-mods/` by hand needs no native consent.
        let native = row.native();
        let flip = switch(format!("native-switch-{id}"), on, &t);
        // A retired file can't load: Remove is all its row offers. It can't be read, so it has
        // no switch (`Installed::switch`).
        right = right.when(row.switch, |right| {
            right.child(if named {
                self.with_reason(disabled(flip), reason)
            } else {
                let display_name = display_name.clone();
                flip.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if native && !on && this.settings.native_mods_allowed_at.is_none() {
                        this.pending_consent = Some(PendingConsent::Local(
                            native_consent::NamedMod::untracked(id.clone(), &display_name),
                        ));
                        cx.notify();
                        return;
                    }
                    let home = this.mods.home();
                    // An update holds the folder: the window doesn't wait for it.
                    let Some(_lock) = horizon_launcher::browser::try_lock_home(&home) else {
                        this.mods.message =
                            Some(Err(tr("Wait for the current operation to finish.").into()));
                        cx.notify();
                        return;
                    };
                    this.mods.message =
                        horizon_launcher::browser::java::set_enabled(&home, &id, !on)
                            .err()
                            .map(Err);
                    this.instance_mods_changed();
                    cx.notify();
                }))
            })
        });
        if native {
            right = right.child(blocks::badge(tr("NATIVE"), t.muted, &t));
        }
        // Canceling its prompt turns `mod.<id>` off: only a row that may switch it asks.
        if native && row.switch && self.settings.native_mods_allowed_at.is_none() {
            let id = row.id.clone();
            let display_name = display_name.clone();
            right = right
                .child(blocks::badge(tr("Needs permission"), t.muted, &t))
                .child(
                    button(
                        SharedString::from(format!("native-allow-{id}")),
                        "Allow native mods",
                        Kind::Secondary,
                        &t,
                    )
                    .on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            this.pending_consent = Some(PendingConsent::Local(
                                native_consent::NamedMod::untracked(id.clone(), &display_name),
                            ));
                            cx.notify();
                        },
                    )),
                );
        }
        let confirming = self.github.confirm_remove.as_deref() == Some(&row.file);
        let row = row.clone();
        let remove = button(
            SharedString::from(format!("native-remove-{}", row.file)),
            if confirming {
                "Remove for good"
            } else {
                "Remove"
            },
            Kind::Ghost,
            &t,
        )
        .when(confirming, |b| b.text_color(t.danger));
        right = right.child(if named {
            self.with_reason(disabled(remove), reason)
        } else if busy {
            disabled(remove)
        } else {
            remove.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if this.github.confirm_remove.as_deref() == Some(&row.file) {
                    let home = this.mods.home();
                    let Some(_lock) = horizon_launcher::browser::try_lock_home(&home) else {
                        this.mods.message =
                            Some(Err(tr("Wait for the current operation to finish.").into()));
                        cx.notify();
                        return;
                    };
                    let result = github_mods::remove_installed(&home, &row);
                    this.mods.message =
                        Some(result.map(|_| trf("Removed {name}.", &[("name", &row.id)])));
                    this.github.reread(&home);
                    this.github.confirm_remove = None;
                    this.instance_mods_changed();
                } else {
                    this.github.confirm_remove = Some(row.file.clone());
                }
                cx.notify();
            }))
        });
        right
    }

    pub(super) fn native_mod_row(
        &self,
        row: &native_status::Installed,
        mods_list: Option<&str>,
        busy: bool,
        cx: &Context<Self>,
    ) -> Div {
        let t = self.theme;
        let source = match (row.note(), &row.origin) {
            (Some(note), _) => note.to_string(),
            (None, Some(o)) => trf("from GitHub: {source}", &[("source", &o.label())]),
            (None, None) => trf("Local file · {file}", &[("file", &row.file)]),
        };
        slot_row(
            Some(blocks::slot(None, &row.id, 40., &t)),
            row.id.clone(),
            Some(
                div()
                    .flex()
                    .flex_col()
                    .child(row.version.clone())
                    .child(source)
                    .into_any_element(),
            ),
            Some(
                self.native_mod_actions(row, mods_list, busy, cx)
                    .into_any_element(),
            ),
            &t,
        )
    }
}
