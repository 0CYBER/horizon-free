//! The two sidebars and Settings share update actions. Dismissal only affects the sidebars.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum UpdateAction {
    Apply,
    DownloadAgain,
    Download,
    Fetch,
    Check,
}

#[derive(Clone, Copy)]
pub(super) enum UpdateNotice<'a> {
    Downloading(&'a str, f32),
    Ready {
        version: &'a str,
        deferred: bool,
    },
    Recovery {
        error: Option<&'a str>,
        download: Option<UpdateAction>,
        hidden: bool,
    },
}

#[derive(Clone, Copy)]
pub(super) enum UpdatePresentation<'a> {
    Notice(UpdateNotice<'a>),
    Failed(&'a str),
    Idle(Option<UpdateAction>),
}

impl<'a> UpdatePresentation<'a> {
    pub(super) fn sidebar(self) -> Option<UpdateNotice<'a>> {
        match self {
            Self::Notice(UpdateNotice::Ready { deferred: true, .. })
            | Self::Notice(UpdateNotice::Recovery { hidden: true, .. }) => None,
            Self::Notice(notice) => Some(notice),
            Self::Failed(_) | Self::Idle(_) => None,
        }
    }

    pub(super) fn settings_action(self) -> Option<UpdateAction> {
        match self {
            Self::Notice(UpdateNotice::Downloading(..))
            | Self::Notice(UpdateNotice::Ready { deferred: true, .. }) => None,
            Self::Notice(UpdateNotice::Ready { .. }) => Some(UpdateAction::Apply),
            Self::Notice(UpdateNotice::Recovery { download, .. }) => download,
            Self::Failed(_) => Some(UpdateAction::Check),
            Self::Idle(action) => action,
        }
    }
}

impl SelfUpdate {
    fn presentation(
        &self,
        hidden: bool,
        deferred: bool,
        available: bool,
        website: &str,
        managed: bool,
        allowed: impl FnOnce() -> bool,
    ) -> UpdatePresentation<'_> {
        use UpdateAction::*;
        use UpdatePresentation::*;
        let offer_page = || launcher_setup::download_page_offered(website, managed);
        match self {
            Self::Downloading(version, progress) => {
                Notice(UpdateNotice::Downloading(version, *progress))
            }
            Self::Ready(version) => Notice(UpdateNotice::Ready { version, deferred }),
            Self::Stuck(error) => Notice(UpdateNotice::Recovery {
                error: error.as_deref(),
                download: offer_page().then_some(DownloadAgain),
                hidden,
            }),
            Self::Idle if available && !managed && allowed() => Idle(Some(Fetch)),
            Self::Idle if available => Idle(offer_page().then_some(Download)),
            Self::Idle => Idle(Some(Check)),
            Self::Failed(error) => Failed(error),
        }
    }
}

impl Launcher {
    pub(super) fn launcher_update(&self) -> UpdatePresentation<'_> {
        self.self_update.presentation(
            self.self_update_hidden,
            self.picker.builds.busy(),
            self.updates.launcher.is_some(),
            &self.links.website,
            backend::package_managed_launcher(),
            backend::self_update_allowed,
        )
    }

    /// Bind the action to the surface's own button, preserving the release shown at render time.
    pub(super) fn update_button(
        &self,
        control: Stateful<Div>,
        action: UpdateAction,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        match action {
            UpdateAction::Download | UpdateAction::DownloadAgain => {
                let url = backend::download_page(&self.links.website);
                control.on_click(move |_, _, cx| cx.open_url(&url))
            }
            UpdateAction::Fetch => {
                let release = self.updates.launcher.clone();
                control.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if let Some(release) = release.clone() {
                        this.update_launcher(release);
                    }
                    cx.notify();
                }))
            }
            UpdateAction::Check => control.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.check_updates(ReleaseCheck::Refresh);
                cx.notify();
            })),
            UpdateAction::Apply => control.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.apply_launcher_update(cx);
                cx.notify();
            })),
        }
    }

    pub(super) fn dismiss_update_button(
        &self,
        control: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        control.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            this.self_update_hidden = true;
            cx.notify();
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dismissing_recovery_keeps_the_settings_download() {
        let stuck = SelfUpdate::Stuck(Some("cannot replace".into()));
        let show =
            |hidden| stuck.presentation(hidden, false, true, "https://example.com", false, || true);
        assert!(matches!(
            show(false).sidebar(),
            Some(UpdateNotice::Recovery {
                error: Some("cannot replace"),
                download: Some(UpdateAction::DownloadAgain),
                ..
            })
        ));
        let dismissed = show(true);
        assert!(dismissed.sidebar().is_none());
        assert_eq!(
            dismissed.settings_action(),
            Some(UpdateAction::DownloadAgain)
        );
    }

    #[test]
    fn managed_launchers_never_offer_a_direct_download() {
        for state in [SelfUpdate::Stuck(None), SelfUpdate::Idle] {
            for allowed in [true, false] {
                let view =
                    state.presentation(false, false, true, "https://example.com", true, || allowed);
                assert_eq!(view.settings_action(), None);
                assert!(!matches!(
                    view.sidebar(),
                    Some(UpdateNotice::Recovery {
                        download: Some(_),
                        ..
                    })
                ));
            }
        }
    }
}
