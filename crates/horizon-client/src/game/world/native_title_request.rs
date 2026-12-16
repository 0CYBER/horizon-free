//! `host.request_title(request)`: a native mod that draws its own title main page (it cancels `screen_render_pre` on
//! the `title` screen) asks for what that page's buttons do. The request is queued, and the title's next frame runs
//! it through the button's own path (`Title::enter_singleplayer`, `open_new_world`, `open_server_list`,
//! `direct_join`, then `title_action` for a join, Options, Mods and Quit). Nothing happens inside the mod's call. Off the
//! title's main page, and for a `Connect` without the caller's own `[native] world_control`, the answer is a code
//! and nothing is touched.
use super::native_world_request::TitleState;
use super::*;
use horizon_client::options_ui::Page;
use mod_api::{NativeTitleResult, TitleRequest};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum PendingTitleRequest {
    Title(TitleRequest),
    OptionsPage(Page),
}

/// The queue's decision, apart from the game: `title` where the title is, `on_title` whether any title screen is up
/// with no world (where `MainPage` may go), whether a world entry is already waiting for the world resources
/// (`entering`), `granted` whether the caller may join a server (asked only for `Connect`, once the title and the
/// queue allow a request), and the waiting request.
fn queue(
    title: TitleState,
    on_title: bool,
    entering: bool,
    granted: impl FnOnce() -> bool,
    request: TitleRequest,
    pending: &mut Option<PendingTitleRequest>,
) -> NativeTitleResult {
    if pending.is_some() || entering {
        return NativeTitleResult::Busy;
    }
    let here = match request {
        TitleRequest::MainPage => on_title,
        _ => title == TitleState::Main,
    };
    if !here {
        return NativeTitleResult::NotTitle;
    }
    if let TitleRequest::Connect(address) = &request {
        if !granted() {
            return NativeTitleResult::NotPermitted;
        }
        if !horizon_protocol::servers::is_valid_address(address) {
            return NativeTitleResult::InvalidRequest;
        }
    }
    *pending = Some(PendingTitleRequest::Title(request));
    NativeTitleResult::Queued
}

impl Game<'_> {
    pub(in crate::game) fn request_title(&mut self, request: TitleRequest) -> NativeTitleResult {
        let title = self.title_state();
        let on_title = self.on_title_screen();
        let entering = self.pending_entry.is_some();
        // The queue slot is taken out so the grant can read the game beside it.
        let mut pending = self.native_title_request.take();
        let answer = queue(
            title,
            on_title,
            entering,
            || self.native_grant(|native| native.world_control).is_some(),
            request,
            &mut pending,
        );
        self.native_title_request = pending;
        answer
    }

    pub(in crate::game) fn request_title_options_page(
        &mut self,
        page: String,
    ) -> NativeTitleResult {
        if self.native_title_request.is_some() || self.pending_entry.is_some() {
            return NativeTitleResult::Busy;
        }
        if self.title_state() != TitleState::Main {
            return NativeTitleResult::NotTitle;
        }
        let Some(page) = Self::named_options_page(&page) else {
            return NativeTitleResult::InvalidRequest;
        };
        self.native_title_request = Some(PendingTitleRequest::OptionsPage(page));
        NativeTitleResult::Queued
    }

    /// A title screen is up (the main page or any other) with no world and no in-game screen over it.
    fn on_title_screen(&self) -> bool {
        self.title.is_some() && self.screen == Screen::Playing
    }

    /// Whether `request` may still run where the title is: `MainPage` from any title screen, the rest on the main page.
    fn title_request_here(&self, request: &PendingTitleRequest) -> bool {
        match request {
            PendingTitleRequest::Title(TitleRequest::MainPage) => self.on_title_screen(),
            _ => self.title_state() == TitleState::Main,
        }
    }

    /// After each window event: a queued request whose page has closed is dropped, so leaving the main page and
    /// coming back to it before the title's next frame does not run it on the new visit.
    pub(in crate::game) fn forget_stale_native_title_request(&mut self) {
        if self
            .native_title_request
            .as_ref()
            .is_some_and(|request| !self.title_request_here(request))
        {
            self.native_title_request = None;
        }
    }

    /// The title frame's turn for a queued request, run as the main page's button would run it. A request that
    /// outlives the main page (for `MainPage`: the title), or that meets a world entry already waiting for its
    /// resources, is dropped.
    pub(in crate::game) fn drain_native_title_request(
        &mut self,
        event_loop: &dyn EventLoopCtl,
    ) -> Result<()> {
        let Some(request) = self.native_title_request.take() else {
            return Ok(());
        };
        if !self.title_request_here(&request) || self.pending_entry.is_some() {
            return Ok(());
        }
        let request = match request {
            PendingTitleRequest::OptionsPage(page) => {
                if let Some(title) = self.title.as_mut() {
                    title.discard_title_fade();
                }
                self.open_options_at(true, page);
                return Ok(());
            }
            PendingTitleRequest::Title(request) => request,
        };
        let Some(title) = self.title.as_mut() else {
            return Ok(());
        };
        let action = match request {
            TitleRequest::WorldList => {
                title.enter_singleplayer();
                None
            }
            TitleRequest::CreateWorld => {
                title.open_new_world();
                None
            }
            TitleRequest::ServerList => {
                title.open_server_list();
                None
            }
            TitleRequest::Connect(address) => title.direct_join(&address),
            TitleRequest::Options => {
                title.discard_title_fade();
                Some(horizon_client::title::Action::Options)
            }
            TitleRequest::Mods => {
                title.discard_title_fade();
                Some(horizon_client::title::Action::Mods)
            }
            TitleRequest::Quit => Some(horizon_client::title::Action::Quit),
            TitleRequest::MainPage => {
                title.set_mode(horizon_client::title::Mode::Main);
                None
            }
            _ => None,
        };
        match action {
            Some(action) => self.title_action(event_loop, action),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "daily"]
    fn a_named_options_page_opens_on_the_next_title_frame_and_closes_to_title() {
        use mod_api::{
            ClientHost, ClientTickPreEvent, Hooks, ModEntry, ScreenClosingEvent, ScreenOpening,
            ScreenOpeningEvent,
        };
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };

        struct OpenControls {
            opening: Arc<AtomicBool>,
            closing: Arc<AtomicBool>,
        }
        #[mod_api::__subscriptions]
        impl Hooks for OpenControls {
            fn client_tick_pre(&self, host: &mut dyn ClientHost, _: &mut ClientTickPreEvent) {
                assert_eq!(
                    host.request_title_options_page("other".into()),
                    NativeTitleResult::InvalidRequest
                );
                assert_eq!(
                    host.request_title_options_page("controls".into()),
                    NativeTitleResult::Queued
                );
                assert_eq!(
                    host.request_title(TitleRequest::Options),
                    NativeTitleResult::Busy
                );
            }

            fn screen_opening(
                &self,
                _: &dyn ClientHost,
                event: &mut ScreenOpeningEvent<'_>,
            ) -> Option<ScreenOpening> {
                if event.new.id == "options" {
                    self.opening.store(true, Ordering::Relaxed);
                }
                None
            }

            fn screen_closing(&self, _: &dyn ClientHost, event: &mut ScreenClosingEvent<'_>) {
                if event.screen.id == "options" {
                    self.closing.store(true, Ordering::Relaxed);
                }
            }
        }

        struct TestLoop;
        impl EventLoopCtl for TestLoop {
            fn exit(&self) {
                panic!("changing the options page must not exit");
            }
            fn set_control_flow(&self, _: winit::event_loop::ControlFlow) {}
        }

        let opening = Arc::new(AtomicBool::new(false));
        let closing = Arc::new(AtomicBool::new(false));
        mod_platform::testing::with_mods(
            vec![ModEntry::new(
                "title_options_navigation",
                Box::new(OpenControls {
                    opening: opening.clone(),
                    closing: closing.clone(),
                }),
            )]
            .into(),
            || {
                crate::game::native_entity_refs::tests::with_client_game(|game| {
                    let mut title = game.new_title(game.save.root.clone());
                    title.mode = horizon_client::title::Mode::Main;
                    game.title = Some(title);
                    game.player = None;
                    game.screen = Screen::Playing;

                    game.native_client_tick_pre();
                    assert_eq!(game.title_state(), TitleState::Main);
                    game.drain_native_title_request(&TestLoop).unwrap();
                    assert_eq!(game.options_page().as_deref(), Some("controls"));
                    assert!(opening.load(Ordering::Relaxed));
                    assert_eq!(
                        game.request_title_options_page("sound".into()),
                        NativeTitleResult::NotTitle
                    );

                    game.options_key(winit::keyboard::KeyCode::Escape, None)
                        .unwrap();
                    assert_eq!(game.title_state(), TitleState::Main);
                    assert!(game.options_page().is_none());
                    assert!(closing.load(Ordering::Relaxed));

                    assert_eq!(
                        game.request_title(TitleRequest::Options),
                        NativeTitleResult::Queued
                    );
                    assert_eq!(
                        game.request_title_options_page("controls".into()),
                        NativeTitleResult::Busy
                    );
                    game.drain_native_title_request(&TestLoop).unwrap();
                    assert_eq!(game.options_page().as_deref(), Some("main"));
                    println!(
                        "Controls opens on the next title frame, fires both screen hooks and returns to title; the original Options request still opens main."
                    );
                });
            },
        );
    }

    #[test]
    fn only_the_main_page_queues_and_only_a_granted_mod_joins() {
        let mut pending = None;
        let ask =
            |title, entering, granted: bool, request, pending: &mut Option<PendingTitleRequest>| {
                queue(
                    title,
                    title == TitleState::Main,
                    entering,
                    || granted,
                    request,
                    pending,
                )
            };
        // Off the main page, nothing is queued.
        assert_eq!(
            ask(
                TitleState::Elsewhere,
                false,
                true,
                TitleRequest::WorldList,
                &mut pending
            ),
            NativeTitleResult::NotTitle
        );
        // A join needs the caller's own world_control and an address Direct Connection takes.
        let join = |a: &str| TitleRequest::Connect(a.to_owned());
        assert_eq!(
            ask(
                TitleState::Main,
                false,
                false,
                join("play.example.net"),
                &mut pending
            ),
            NativeTitleResult::NotPermitted
        );
        assert_eq!(
            ask(
                TitleState::Main,
                false,
                true,
                join("bad host:x"),
                &mut pending
            ),
            NativeTitleResult::InvalidRequest
        );
        assert!(pending.is_none());
        // The buttons any player can click need no permission; one request at a time.
        assert_eq!(
            ask(
                TitleState::Main,
                false,
                false,
                TitleRequest::CreateWorld,
                &mut pending
            ),
            NativeTitleResult::Queued
        );
        assert_eq!(
            ask(
                TitleState::Main,
                false,
                true,
                join("play.example.net:25565"),
                &mut pending
            ),
            NativeTitleResult::Busy
        );
        assert_eq!(
            pending,
            Some(PendingTitleRequest::Title(TitleRequest::CreateWorld))
        );
        // MainPage goes from any title screen (a disconnect screen, the server list), not from a world.
        assert_eq!(
            queue(
                TitleState::Elsewhere,
                true,
                false,
                || false,
                TitleRequest::MainPage,
                &mut None
            ),
            NativeTitleResult::Queued
        );
        assert_eq!(
            queue(
                TitleState::Elsewhere,
                false,
                false,
                || false,
                TitleRequest::MainPage,
                &mut None
            ),
            NativeTitleResult::NotTitle
        );
        // A world entry waiting for its resources keeps the queue shut.
        assert_eq!(
            ask(TitleState::Main, true, true, TitleRequest::Quit, &mut None),
            NativeTitleResult::Busy
        );
    }
}
