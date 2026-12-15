//! The instance dialog's Version section for Horizon (`glass_instance.rs`): the Minecraft version
//! when the release list names them (#23669), the channel, and the engine version, each picker
//! opening as the Versions page's darker fold.
use super::*;
use crate::glass_ui::{self as ui, white};
use glass_instance::{choice_text, list_box, list_choice, section, tick};
use horizon_launcher::instances::Channel;
use horizon_launcher::nightly::StableBuild;
use horizon_launcher::version_groups::{Group, Groups};
use horizon_theme::glass::{fill, ink, radius};

/// Which Minecraft version bucket a Horizon draft currently targets when the release list is
/// grouped by Minecraft version.
#[derive(Clone, Debug, PartialEq, Eq)]
enum SelectedMinecraft {
    /// Targets the current Minecraft version (or a local build without catalog grouping).
    Current,
    /// Targets an earlier (outdated/unsupported) Minecraft version, whether or not that group is
    /// still listed in the catalog.
    Earlier {
        minecraft: String,
        group: Option<Group>,
    },
    /// Targets a listed legacy release in `Groups::unknown` that lacks usable Minecraft metadata.
    LegacyUnknown,
}

/// What clicking a picker row does to the instance dialog draft.
#[derive(Clone, Debug, PartialEq, Eq)]
enum PickAction {
    /// Already selected: close the picker without altering the draft's pin or channel.
    Keep,
    /// Set `d.pin` while leaving `d.channel` unchanged.
    Pin(Option<String>),
    /// Set both `d.channel` and `d.pin`.
    ChannelAndPin(Channel, Option<String>),
    /// Nonselectable row (e.g. no build is installed or downloadable for this platform).
    Disabled,
}

/// Whether `release` can be selected on this platform: downloadable or already installed.
fn is_eligible(release: &Release, installed: &[String]) -> bool {
    release.asset.is_some() || installed.iter().any(|t| t == &release.tag)
}

/// The build an unpinned draft on `channel` effectively targets: the installed build Play runs
/// today, else the first build Save would download on a fresh install.
fn unpinned_effective_tag(
    channel: Channel,
    followed: Option<&str>,
    stable: &[StableBuild],
    all: &[String],
) -> Option<String> {
    followed.map(str::to_owned).or_else(|| match channel {
        Channel::Stable => stable.first().map(|b| b.tag.clone()),
        Channel::Nightly => all.first().cloned(),
    })
}

/// Classifies `effective_tag` against `groups` so Instance Settings agrees with what the instance
/// actually runs, distinguishes retained legacy releases from the current group, and recognizes
/// installed builds whose Minecraft version aged out of the catalog.
fn classify_selected_minecraft<'a>(
    groups: &Groups,
    releases: &[Release],
    effective_tag: Option<&str>,
    minecraft_of: impl Fn(&str) -> Option<&'a str>,
) -> SelectedMinecraft {
    let Some(tag) = effective_tag else {
        return SelectedMinecraft::Current;
    };
    if let Some(mc) = minecraft_of(tag) {
        if mc == groups.current.minecraft {
            SelectedMinecraft::Current
        } else {
            let group = groups.earlier.iter().find(|e| e.minecraft == mc).cloned();
            SelectedMinecraft::Earlier {
                minecraft: mc.to_owned(),
                group,
            }
        }
    } else if groups.unknown.iter().any(|&i| releases[i].tag == tag) {
        SelectedMinecraft::LegacyUnknown
    } else {
        SelectedMinecraft::Current
    }
}

/// Click action for the Current Minecraft version row.
#[allow(clippy::too_many_arguments)]
fn current_group_action<'a>(
    already_current: bool,
    channel: Channel,
    groups: &Groups,
    releases: &[Release],
    installed: &[String],
    stable: &[StableBuild],
    all: &[String],
    followed_stable: Option<&str>,
    followed_nightly: Option<&str>,
    minecraft_of: impl Fn(&str) -> Option<&'a str>,
) -> PickAction {
    if already_current {
        return PickAction::Keep;
    }
    let unpinned_is_current = |ch: Channel| {
        let followed = match ch {
            Channel::Stable => followed_stable,
            Channel::Nightly => followed_nightly,
        };
        unpinned_effective_tag(ch, followed, stable, all)
            .as_deref()
            .and_then(&minecraft_of)
            == Some(groups.current.minecraft.as_str())
    };
    if unpinned_is_current(channel) {
        return PickAction::Pin(None);
    }
    if channel != Channel::Nightly && unpinned_is_current(Channel::Nightly) {
        return PickAction::ChannelAndPin(Channel::Nightly, None);
    }
    if channel == Channel::Stable {
        if let Some(tag) = stable.iter().map(|b| b.tag.as_str()).find(|tag| {
            minecraft_of(tag) == Some(groups.current.minecraft.as_str())
                && releases
                    .iter()
                    .find(|r| r.tag == *tag)
                    .is_some_and(|r| is_eligible(r, installed))
        }) {
            return PickAction::Pin(Some(tag.to_owned()));
        }
    }
    if let Some(&i) = groups
        .current
        .builds
        .iter()
        .find(|&&i| is_eligible(&releases[i], installed))
    {
        return PickAction::ChannelAndPin(Channel::Nightly, Some(releases[i].tag.clone()));
    }
    PickAction::Disabled
}

/// Click action for an earlier Minecraft version group row.
fn earlier_group_action(
    already_selected: bool,
    group: &Group,
    releases: &[Release],
    installed: &[String],
) -> PickAction {
    if already_selected {
        return PickAction::Keep;
    }
    match group
        .builds
        .iter()
        .copied()
        .find(|&i| is_eligible(&releases[i], installed))
    {
        Some(i) => PickAction::Pin(Some(releases[i].tag.clone())),
        None => PickAction::Disabled,
    }
}

/// Builds shown under `Other builds` in the Engine version picker: local developer/imported
/// builds, retained legacy untagged Nightlies (filtered by `show_outdated` when grouped, always
/// keeping installed or pinned builds), and any pinned build not otherwise listed.
#[allow(clippy::too_many_arguments)]
fn other_builds<'a>(
    all: Vec<String>,
    builds: &[String],
    has_groups: bool,
    show_outdated: bool,
    installed: &[String],
    pin: Option<&str>,
    clear_for_earlier: bool,
    minecraft_of: impl Fn(&str) -> Option<&'a str>,
) -> Vec<String> {
    let mut others: Vec<String> = if clear_for_earlier {
        Vec::new()
    } else {
        all.into_iter()
            .filter(|t| {
                if builds.contains(t) {
                    return false;
                }
                if horizon_launcher::nightly::date_of(t).is_none() {
                    return true;
                }
                has_groups
                    && minecraft_of(t).is_none()
                    && (show_outdated
                        || installed.iter().any(|i| i == t)
                        || pin == Some(t.as_str()))
            })
            .collect()
    };
    if let Some(p) =
        pin.filter(|p| !builds.iter().any(|b| b == p) && !others.iter().any(|o| o == p))
    {
        others.push(p.to_owned());
    }
    others
}

/// Head configuration for a picker in the Versions page's fold style.
struct FoldHead {
    id: &'static str,
    label: String,
    badge: Option<Div>,
    open: bool,
    warn: bool,
}

/// A picker in the Versions page's fold style: `label` (with optional status badge) and a turning
/// chevron on a 44 px head, and opened, `list` in a darker fold under it, both in one rounded frame.
fn fold(
    head: FoldHead,
    list: Stateful<Div>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    t: &Theme,
) -> Div {
    let open = head.open;
    let warn = head.warn;
    let trigger = keyboard(
        div()
            .id(head.id)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .h(px(44.))
            .px(px(14.))
            .cursor_pointer()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .min_w_0()
                    .flex_1()
                    .child(
                        ui::text(14., FontWeight::MEDIUM, ink::FULL)
                            .min_w_0()
                            .truncate()
                            .child(head.label),
                    )
                    .children(head.badge),
            )
            .child(
                ui::icon("arrow-down-01", 16., white(ink::NOTE)).with_transformation(
                    gpui::Transformation::rotate(gpui::radians(if open {
                        std::f32::consts::PI
                    } else {
                        0.
                    })),
                ),
            )
            .on_click(on_click),
        t,
    );
    div()
        .flex()
        .flex_col()
        .overflow_hidden()
        .rounded(px(radius::ROW))
        .border_1()
        .border_color(if warn {
            ui::warn().opacity(0.65)
        } else {
            white(ui::edge::REST)
        })
        .bg(if warn {
            ui::danger().opacity(if open { 0.16 } else { 0.10 })
        } else {
            white(if open { fill::ACTIVE } else { 0.06 })
        })
        .child(trigger)
        .when(open, |d| {
            d.child(
                div()
                    .p(px(6.))
                    .bg(gpui::black().opacity(0.25))
                    .child(list.bg(gpui::transparent_black())),
            )
        })
}

/// A selectable choice's title with an optional status badge above a tabular-figures subtitle.
fn version_choice_text(title: String, badge: Option<Div>, note: String) -> Div {
    if badge.is_none() {
        return choice_text(title, note);
    }
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .gap(px(2.))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.))
                .child(
                    ui::text(14., FontWeight::MEDIUM, ink::FULL)
                        .truncate()
                        .child(title),
                )
                .children(badge),
        )
        .children((!note.is_empty()).then(|| {
            ui::tabular(ui::text(12.5, FontWeight::NORMAL, ink::QUIET))
                .truncate()
                .child(note)
        }))
}

impl Launcher {
    /// Horizon's version. When the release list names Minecraft versions (#23669), first which one:
    /// the newest offers the channel (Stable or Nightly) and its builds under "Latest" (which follows
    /// each new one); an earlier one offers only its own builds, and picking it pins its newest. Then
    /// the engine version: a fold of the builds, newest first. Any pick is kept, and installed on
    /// Create when it isn't yet.
    pub(super) fn horizon_versions(&mut self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let soft = self.look.accent_soft;
        let Some(d) = self.instances.dialog.as_ref() else {
            return div();
        };
        let (channel, pin) = (d.channel, d.pin.clone());
        let (open, minecraft_open) = (self.version_menu, self.minecraft_menu);
        let stable = self.stable_builds();
        let all = self.horizon_choices();
        let releases: &[Release] = match &self.releases {
            Load::Ready(r) => r,
            _ => &[],
        };
        let groups = horizon_launcher::version_groups::groups(releases);
        let followed_stable = self.followed_version(Channel::Stable);
        let followed_nightly = self.followed_version(Channel::Nightly);
        let followed = match channel {
            Channel::Stable => followed_stable.as_deref(),
            Channel::Nightly => followed_nightly.as_deref(),
        };
        let effective_tag = pin
            .clone()
            .or_else(|| unpinned_effective_tag(channel, followed, &stable, &all));
        let selected_mc = match groups.as_ref() {
            Some(g) => classify_selected_minecraft(g, releases, effective_tag.as_deref(), |tag| {
                self.minecraft_of_tag(tag)
            }),
            None => SelectedMinecraft::Current,
        };
        let is_current_mc = matches!(selected_mc, SelectedMinecraft::Current);
        let is_earlier_mc = matches!(selected_mc, SelectedMinecraft::Earlier { .. });
        let nightly = |tag: &String| horizon_launcher::nightly::date_of(tag).is_some();
        let current = groups.as_ref().map(|g| g.current.minecraft.clone());
        let show_outdated = self.settings.show_outdated_versions;
        // This version's builds: an earlier one's own (eligible on this platform, plus any
        // existing pin), none for a retained legacy build (shown in Other builds), else the
        // channel's of the current Minecraft version.
        let builds: Vec<String> = match &selected_mc {
            SelectedMinecraft::Earlier {
                group: Some(group), ..
            } => group
                .builds
                .iter()
                .copied()
                .filter(|&i| {
                    is_eligible(&releases[i], &self.installed)
                        || pin.as_deref() == Some(releases[i].tag.as_str())
                })
                .map(|i| releases[i].tag.clone())
                .collect(),
            SelectedMinecraft::Earlier { group: None, .. } => {
                effective_tag.clone().into_iter().collect()
            }
            SelectedMinecraft::LegacyUnknown => Vec::new(),
            SelectedMinecraft::Current => match channel {
                Channel::Stable => stable.iter().map(|b| b.tag.clone()).collect::<Vec<_>>(),
                Channel::Nightly => all
                    .iter()
                    .filter(|t| nightly(t))
                    .cloned()
                    .collect::<Vec<_>>(),
            }
            .into_iter()
            .filter(|tag| current.is_none() || self.minecraft_of_tag(tag) == current.as_deref())
            .collect(),
        };
        let others = other_builds(
            all.clone(),
            &builds,
            current.is_some(),
            show_outdated,
            &self.installed,
            pin.as_deref(),
            is_earlier_mc,
            |tag| self.minecraft_of_tag(tag),
        );
        let name = |tag: &str| match stable
            .iter()
            .find(|b| b.tag == tag && channel == Channel::Stable)
            .and_then(|b| b.week.as_deref())
        {
            Some(week) => trf(
                "Week of {date}",
                &[("date", &glass_versions::published(week, ""))],
            ),
            None => self.version_label(tag),
        };
        let row = |id: String,
                   on: bool,
                   title: String,
                   badge: Option<Div>,
                   note: String,
                   action: PickAction|
         -> Stateful<Div> {
            if action == PickAction::Disabled {
                return div()
                    .id(SharedString::from(id))
                    .relative()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(16.))
                    .px(px(16.))
                    .py(px(10.))
                    .rounded(px(radius::ROW))
                    .opacity(0.45)
                    .child(version_choice_text(title, badge, note).flex_1())
                    .child(tick(false, soft));
            }
            list_choice(id, on, &t)
                .py(px(10.))
                .child(version_choice_text(title, badge, note).flex_1())
                .child(tick(on, soft))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if let Some(d) = &mut this.instances.dialog {
                        match &action {
                            PickAction::Keep | PickAction::Disabled => {}
                            PickAction::Pin(pick) => d.pin = pick.clone(),
                            PickAction::ChannelAndPin(ch, pick) => {
                                d.channel = *ch;
                                d.pin = pick.clone();
                            }
                        }
                    }
                    this.version_menu = false;
                    this.minecraft_menu = false;
                    cx.notify();
                }))
        };
        // The Minecraft version, when the list names them: the current one, plus earlier ones when
        // opted in (or the instance's own already-selected earlier version when off, so the player
        // can always see it and switch back to Current).
        let minecraft = groups.as_ref().map(|g| {
            let current_action = current_group_action(
                is_current_mc,
                channel,
                g,
                releases,
                &self.installed,
                &stable,
                &all,
                followed_stable.as_deref(),
                followed_nightly.as_deref(),
                |tag| self.minecraft_of_tag(tag),
            );
            let eligible_current = g
                .current
                .builds
                .iter()
                .filter(|&&i| is_eligible(&releases[i], &self.installed))
                .count();
            let current_note = if eligible_current > 0 {
                format!(
                    "{} · {}",
                    tr("Latest"),
                    glass_versions::build_count_label(eligible_current),
                )
            } else {
                tr("No build for this platform").to_string()
            };
            let mut rows = vec![row(
                format!("instance-minecraft-{}", g.current.minecraft),
                is_current_mc,
                trf("Minecraft {version}", &[("version", &g.current.minecraft)]),
                Some(glass_versions::current_supported_badge()),
                current_note,
                current_action,
            )];
            let selected_earlier_mc = match &selected_mc {
                SelectedMinecraft::Earlier { minecraft, .. } => Some(minecraft.as_str()),
                _ => None,
            };
            let visible_earlier = horizon_launcher::version_groups::visible_earlier_for_instance(
                g,
                show_outdated,
                selected_earlier_mc,
            );
            let hidden_in_picker = !show_outdated && visible_earlier.len() < g.earlier.len();
            for group in visible_earlier {
                let is_selected = selected_earlier_mc == Some(group.minecraft.as_str());
                let action = earlier_group_action(is_selected, group, releases, &self.installed);
                let first_eligible = group
                    .builds
                    .iter()
                    .copied()
                    .find(|&i| is_eligible(&releases[i], &self.installed));
                let eligible_count = group
                    .builds
                    .iter()
                    .filter(|&&i| is_eligible(&releases[i], &self.installed))
                    .count();
                let note = match first_eligible {
                    Some(idx) => format!(
                        "{} · {}",
                        trf(
                            "Last updated {date}",
                            &[("date", &glass_versions::published(&releases[idx].date, ""))],
                        ),
                        glass_versions::build_count_label(eligible_count),
                    ),
                    None => tr("No build for this platform").to_string(),
                };
                rows.push(row(
                    format!("instance-minecraft-{}", group.minecraft),
                    is_selected,
                    trf("Minecraft {version}", &[("version", &group.minecraft)]),
                    Some(glass_versions::outdated_unsupported_badge()),
                    note,
                    action,
                ));
            }
            let list = list_box("instance-minecraft-list", 260.)
                .children(rows)
                .when(hidden_in_picker, |d| {
                    d.child(
                        ui::text(12., FontWeight::NORMAL, ink::QUIET)
                            .px(px(14.))
                            .py(px(8.))
                            .child(tr(
                                "Older Minecraft versions are hidden by default (Settings).",
                            )),
                    )
                });
            let (head_label, head_badge, head_warn) = match &selected_mc {
                SelectedMinecraft::Current => (
                    trf("Minecraft {version}", &[("version", &g.current.minecraft)]),
                    Some(glass_versions::current_supported_badge()),
                    false,
                ),
                SelectedMinecraft::Earlier { minecraft, .. } => (
                    trf("Minecraft {version}", &[("version", minecraft)]),
                    Some(glass_versions::outdated_unsupported_badge()),
                    true,
                ),
                SelectedMinecraft::LegacyUnknown => (
                    tr("Other builds").to_string(),
                    Some(glass_versions::outdated_unsupported_badge()),
                    true,
                ),
            };
            fold(
                FoldHead {
                    id: "instance-minecraft-menu",
                    label: head_label,
                    badge: head_badge,
                    open: minecraft_open,
                    warn: head_warn,
                },
                list,
                cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.minecraft_menu = !this.minecraft_menu;
                    this.version_menu = false;
                    cx.notify();
                }),
                &t,
            )
        });
        let outdated_callout = match &selected_mc {
            SelectedMinecraft::Earlier { minecraft, .. } => {
                Some(glass_versions::outdated_banner(minecraft))
            }
            SelectedMinecraft::Current | SelectedMinecraft::LegacyUnknown => None,
        };
        let this = cx.entity().downgrade();
        let segs = ui::segments(
            "instance-channel",
            &[(Channel::Stable, "Stable"), (Channel::Nightly, "Nightly")],
            channel,
            &t,
            move |pick, _, cx| {
                let _ = this.update(cx, |this, cx| {
                    if let Some(d) = this.instances.dialog.as_mut().filter(|d| d.channel != pick) {
                        // A kept build of the other channel would be odd: follow its latest.
                        d.channel = pick;
                        d.pin = None;
                    }
                    this.version_menu = false;
                    cx.notify();
                });
            },
        );
        let note = ui::text(13., FontWeight::NORMAL, ink::QUIET).child(match channel {
            Channel::Stable => tr("One build a week, fewer surprises"),
            Channel::Nightly => tr("Every day's build: newest, may break"),
        });
        let shown = pin
            .as_deref()
            .map_or_else(|| tr("Latest").to_string(), name);
        let details = followed.map_or_else(
            || tr("No version installed").to_string(),
            |tag| {
                trf(
                    "Now {version}. Moves to each new one.",
                    &[("version", &name(tag))],
                )
            },
        );
        // An earlier or legacy version has no "Latest" to follow unless the draft is already
        // unpinned on it (so the active choice stays checked).
        let mut rows = Vec::new();
        if is_current_mc || pin.is_none() {
            rows.push(row(
                "horizon-version-latest".into(),
                pin.is_none(),
                tr("Latest").to_string(),
                (!is_current_mc).then(glass_versions::outdated_tag),
                details,
                PickAction::Pin(None),
            ));
        }
        for tag in &builds {
            rows.push(row(
                format!("horizon-version-{tag}"),
                pin.as_ref() == Some(tag),
                name(tag),
                (!is_current_mc).then(glass_versions::outdated_tag),
                horizon_launcher::nightly::commit_of(tag)
                    .unwrap_or_default()
                    .to_string(),
                PickAction::Pin(Some(tag.clone())),
            ));
        }
        let mut list = list_box("horizon-versions", 260.).children(rows);
        if !others.is_empty() {
            list = list.child(
                ui::text(12., FontWeight::MEDIUM, ink::QUIET)
                    .px(px(16.))
                    .pt(px(10.))
                    .pb(px(4.))
                    .child(tr("Other builds")),
            );
            for tag in &others {
                let is_legacy = groups
                    .as_ref()
                    .is_some_and(|g| g.unknown.iter().any(|&i| releases[i].tag == *tag));
                list = list.child(row(
                    format!("horizon-version-{tag}"),
                    pin.as_ref() == Some(tag),
                    self.version_label(tag),
                    is_legacy.then(glass_versions::outdated_tag),
                    String::new(),
                    PickAction::Pin(Some(tag.clone())),
                ));
            }
        }
        if builds.is_empty() && others.is_empty() {
            let empty = match &self.releases {
                Load::Loading => tr("Loading releases…"),
                _ => tr("No version installed"),
            };
            list = list.child(
                ui::text(13., FontWeight::NORMAL, ink::QUIET)
                    .px(px(16.))
                    .py(px(10.))
                    .child(empty),
            );
        }
        let engine_outdated = !is_current_mc;
        let engine = fold(
            FoldHead {
                id: "horizon-version-menu",
                label: trf("Engine version: {label}", &[("label", &shown)]),
                badge: engine_outdated.then(glass_versions::outdated_tag),
                open,
                warn: engine_outdated,
            },
            list,
            cx.listener(|this, _: &ClickEvent, _, cx| {
                this.version_menu = !this.version_menu;
                this.minecraft_menu = false;
                cx.notify();
            }),
            &t,
        );
        let body = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .children(minecraft.map(|m| div().mb(px(6.)).child(m)))
            .children(outdated_callout.map(|callout| div().mb(px(6.)).child(callout)))
            .when(is_current_mc, |d| {
                d.child(div().flex().child(segs)).child(note)
            })
            .child(div().mt(px(6.)).child(engine));
        section(tr("Version").into(), None, body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_launcher::version_groups;

    fn release(
        tag: &str,
        minecraft: Option<&str>,
        current: bool,
        nightly: bool,
        has_asset: bool,
    ) -> Release {
        Release {
            tag: tag.into(),
            name: String::new(),
            body: String::new(),
            date: String::new(),
            time: String::new(),
            asset: has_asset.then(|| ("https://dl.example/x".into(), 1)),
            prerelease: !current,
            nightly: nightly.then(|| "nightly".into()),
            minecraft: minecraft.map(str::to_owned),
        }
    }

    #[test]
    fn unpinned_stable_on_older_build_classifies_as_earlier_and_current_switches_cleanly() {
        let releases = [
            release("nightly-2027-01-03-ccccccc", Some("26.4"), true, true, true),
            release("v0.3.0", Some("26.3"), true, false, true),
        ];
        let groups = version_groups::groups(&releases).unwrap();
        let installed = vec!["v0.3.0".to_owned()];
        let stable = vec![StableBuild {
            tag: "v0.3.0".into(),
            week: None,
        }];
        let all = vec!["nightly-2027-01-03-ccccccc".into(), "v0.3.0".into()];
        let mc_of = |tag: &str| version_groups::minecraft_of(&releases, tag);

        // Unpinned Stable following installed v0.3.0 (MC 26.3) must show 26.3, not 26.4.
        let eff = unpinned_effective_tag(Channel::Stable, Some("v0.3.0"), &stable, &all);
        let selected = classify_selected_minecraft(&groups, &releases, eff.as_deref(), mc_of);
        assert!(matches!(
            selected,
            SelectedMinecraft::Earlier { ref minecraft, .. } if minecraft == "26.3"
        ));

        // Selecting Current when no 26.4 build is installed switches to Nightly and pins the
        // downloadable 26.4 build so Save actually installs and runs 26.4.
        let action = current_group_action(
            false,
            Channel::Stable,
            &groups,
            &releases,
            &installed,
            &stable,
            &all,
            Some("v0.3.0"),
            Some("v0.3.0"),
            mc_of,
        );
        assert_eq!(
            action,
            PickAction::ChannelAndPin(Channel::Nightly, Some("nightly-2027-01-03-ccccccc".into()))
        );

        // If a 26.4 Nightly IS already installed, selecting Current switches cleanly to unpinned
        // Nightly Latest.
        let action_installed = current_group_action(
            false,
            Channel::Stable,
            &groups,
            &releases,
            &installed,
            &stable,
            &all,
            Some("v0.3.0"),
            Some("nightly-2027-01-03-ccccccc"),
            mc_of,
        );
        assert_eq!(
            action_installed,
            PickAction::ChannelAndPin(Channel::Nightly, None)
        );
    }

    #[test]
    fn reselecting_same_minecraft_group_keeps_existing_pin() {
        let releases = [
            release("nightly-2027-01-03-ccccccc", Some("26.4"), true, true, true),
            release(
                "nightly-2027-01-02-bbbbbbb",
                Some("26.4"),
                false,
                true,
                true,
            ),
            release(
                "nightly-2026-12-13-aaaaaaa",
                Some("26.3"),
                false,
                true,
                true,
            ),
            release(
                "nightly-2026-12-06-9999999",
                Some("26.3"),
                false,
                true,
                true,
            ),
        ];
        let groups = version_groups::groups(&releases).unwrap();
        let installed = vec!["nightly-2027-01-02-bbbbbbb".into()];
        let all = vec![
            "nightly-2027-01-03-ccccccc".into(),
            "nightly-2027-01-02-bbbbbbb".into(),
            "nightly-2026-12-13-aaaaaaa".into(),
            "nightly-2026-12-06-9999999".into(),
        ];
        let mc_of = |tag: &str| version_groups::minecraft_of(&releases, tag);

        assert_eq!(
            current_group_action(
                true,
                Channel::Nightly,
                &groups,
                &releases,
                &installed,
                &[],
                &all,
                None,
                Some("nightly-2027-01-02-bbbbbbb"),
                mc_of,
            ),
            PickAction::Keep
        );
        assert_eq!(
            earlier_group_action(true, &groups.earlier[0], &releases, &installed),
            PickAction::Keep
        );
    }

    #[test]
    fn earlier_group_action_skips_unavailable_builds_and_disables_empty_groups() {
        let releases = [
            release("nightly-2027-01-03-ccccccc", Some("26.4"), true, true, true),
            release(
                "nightly-2026-12-13-noasset",
                Some("26.3"),
                false,
                true,
                false,
            ),
            release(
                "nightly-2026-12-06-hasasset",
                Some("26.3"),
                false,
                true,
                true,
            ),
            release(
                "nightly-2026-11-01-noasset",
                Some("26.2"),
                false,
                true,
                false,
            ),
        ];
        let groups = version_groups::groups(&releases).unwrap();
        let installed: Vec<String> = Vec::new();

        // 26.3 picks the first downloadable build, skipping index 1 which has no asset.
        assert_eq!(
            earlier_group_action(false, &groups.earlier[0], &releases, &installed),
            PickAction::Pin(Some("nightly-2026-12-06-hasasset".into()))
        );
        // 26.2 has no downloadable or installed build: nonselectable.
        assert_eq!(
            earlier_group_action(false, &groups.earlier[1], &releases, &installed),
            PickAction::Disabled
        );
        // Once the 26.2 build is installed locally, it becomes selectable.
        let installed_old = vec!["nightly-2026-11-01-noasset".to_owned()];
        assert_eq!(
            earlier_group_action(false, &groups.earlier[1], &releases, &installed_old),
            PickAction::Pin(Some("nightly-2026-11-01-noasset".into()))
        );
    }

    #[test]
    fn other_builds_applies_opt_in_to_untagged_legacy_downloads_and_distinguishes_legacy_pin() {
        let releases = [
            release("nightly-2027-01-03-ccccccc", Some("26.4"), true, true, true),
            release("nightly-2026-11-01-legacy", None, false, true, true),
            release("nightly-2026-10-20-installed", None, false, true, true),
        ];
        let groups = version_groups::groups(&releases).unwrap();
        let all = vec![
            "nightly-2027-01-03-ccccccc".into(),
            "nightly-2026-11-01-legacy".into(),
            "nightly-2026-10-20-installed".into(),
            "imported-local".into(),
        ];
        let builds = vec!["nightly-2027-01-03-ccccccc".into()];
        let installed = vec![
            "nightly-2026-10-20-installed".into(),
            "imported-local".into(),
        ];
        let mc_of = |tag: &str| version_groups::minecraft_of(&releases, tag);

        // Opt-in off: hides uninstalled, unpinned legacy download; keeps installed legacy and local.
        assert_eq!(
            other_builds(
                all.clone(),
                &builds,
                true,
                false,
                &installed,
                None,
                false,
                mc_of
            ),
            vec!["nightly-2026-10-20-installed", "imported-local"]
        );

        // Opt-in off, pinned to the uninstalled legacy build: keeps the pin too.
        assert_eq!(
            other_builds(
                all.clone(),
                &builds,
                true,
                false,
                &installed,
                Some("nightly-2026-11-01-legacy"),
                false,
                mc_of
            ),
            vec![
                "nightly-2026-11-01-legacy",
                "nightly-2026-10-20-installed",
                "imported-local"
            ]
        );

        // Opt-in on: shows all legacy builds.
        assert_eq!(
            other_builds(all, &builds, true, true, &installed, None, false, mc_of),
            vec![
                "nightly-2026-11-01-legacy",
                "nightly-2026-10-20-installed",
                "imported-local"
            ]
        );

        // Retained legacy pin classifies as LegacyUnknown, not Current.
        assert_eq!(
            classify_selected_minecraft(
                &groups,
                &releases,
                Some("nightly-2026-11-01-legacy"),
                mc_of
            ),
            SelectedMinecraft::LegacyUnknown
        );
    }
}
