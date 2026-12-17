//! `ClientHost::open_url` and `ClientHost::open_folder`: let a client mod ask the
//! player to open an `http`/`https` link through vanilla's link confirmation screen
//! (`ConfirmLinkScreen`), or open its own config/data folder or the player's
//! screenshots folder in the desktop file manager (`Blaze3D.openPath`).
use super::{Game, Screen};
use mod_api::ClientFolder;
use std::path::{Path, PathBuf};

#[cfg(test)]
std::thread_local! {
    static TEST_OPENED_FOLDERS: std::cell::RefCell<Option<Vec<PathBuf>>> =
        const { std::cell::RefCell::new(None) };
}

fn valid_mod_dir_segment(mod_id: &str) -> bool {
    !mod_id.is_empty() && mod_id != "." && mod_id != ".." && !mod_id.contains(['/', '\\', '\0'])
}

impl Game<'_> {
    fn can_open_desktop(&self) -> bool {
        self.options.is_client_start() && !self.options.headless && self.lan_acting.is_none()
    }

    /// `ClientHost::open_url`: queues vanilla's untrusted link confirmation screen
    /// (`ConfirmLinkScreen`) for an `http` or `https` URL. Always asks the player
    /// first; does nothing on a server, for a splitscreen guest, in headless mode,
    /// for non-web or malformed URLs, or while another link prompt is active.
    pub(in crate::game) fn open_url(&self, url: &str) -> bool {
        if !self.can_open_desktop() || !horizon_client::desktop::valid_web_url(url) {
            return false;
        }
        if self.link_prompt.is_some() || self.screen == Screen::ConfirmLink {
            return false;
        }
        let mut pending = self.pending_mod_link.borrow_mut();
        if pending.is_some() {
            return false;
        }
        *pending = Some(url.to_owned());
        true
    }

    /// Opens a link prompt queued by `ClientHost::open_url`, releasing pointer grab
    /// so the player can click Yes, Copy to Clipboard, or No.
    pub(in crate::game) fn apply_pending_mod_link(&mut self) {
        let Some(url) = self.pending_mod_link.borrow_mut().take() else {
            return;
        };
        if self.link_prompt.is_some() || self.screen == Screen::ConfirmLink {
            return;
        }
        if self.open_screen_overlay("link_prompt", |game| {
            // Gui.setScreen: KeyMapping.releaseAll, so held movement keys don't keep moving the player.
            game.keys.clear();
            game.link_prompt = Some(url);
        }) {
            self.capture(false);
        }
    }

    /// Resolves the allowed folder path for `ClientHost::open_folder`, without
    /// creating or opening it.
    pub(in crate::game) fn resolve_mod_folder(&self, folder: ClientFolder) -> Option<PathBuf> {
        if !self.can_open_desktop() {
            return None;
        }
        match folder {
            ClientFolder::Config => {
                let mod_id = mod_api::content::crash::current_native_mod()?;
                valid_mod_dir_segment(mod_id).then(|| Self::game_dir().join("config").join(mod_id))
            }
            ClientFolder::Data => {
                let mod_id = mod_api::content::crash::current_native_mod()?;
                valid_mod_dir_segment(mod_id)
                    .then(|| Self::game_dir().join("horizon-mod-data").join(mod_id))
            }
            ClientFolder::Screenshots => {
                Some(horizon_client::logging::player_dir().join("screenshots"))
            }
            _ => None,
        }
    }

    /// `ClientHost::open_folder`: opens the calling mod's own `config/<mod id>/` or
    /// `horizon-mod-data/<mod id>/` folder, or the player's `screenshots/` folder,
    /// creating it first if missing. Does nothing on a server, for a splitscreen
    /// guest, or in headless mode.
    pub(in crate::game) fn open_folder(&self, folder: ClientFolder) -> bool {
        let Some(dir) = self.resolve_mod_folder(folder) else {
            return false;
        };
        if let Err(error) = std::fs::create_dir_all(&dir) {
            log::warn!("A mod could not create {}: {error}", dir.display());
            return false;
        }
        open_folder_path(&dir)
    }
}

fn open_folder_path(dir: &Path) -> bool {
    #[cfg(test)]
    if let Some(result) = TEST_OPENED_FOLDERS.with(|slot| {
        slot.borrow_mut().as_mut().map(|opened| {
            // Validate the real desktop opener path without spawning a file manager window.
            horizon_client::desktop::opener(dir).map(|_| opened.push(dir.to_path_buf()))
        })
    }) {
        return result.is_ok();
    }
    match horizon_client::desktop::open_path(dir) {
        Ok(()) => true,
        Err(error) => {
            log::warn!("A mod could not open {}: {error}", dir.display());
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::execution_role::ExecutionRole;
    use mod_api::ClientHost;
    use mod_api::content::crash::{ModCall, enter_native_mod};
    use mod_api::prelude::ScreensClientHost;

    fn as_mod<T>(id: &'static str, f: impl FnOnce() -> T) -> T {
        let _guard = enter_native_mod(ModCall {
            id,
            hook: "test",
            part: None,
        });
        f()
    }

    fn capture_opened_folders<T>(f: impl FnOnce() -> T) -> (T, Vec<PathBuf>) {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                TEST_OPENED_FOLDERS.with(|slot| *slot.borrow_mut() = None);
            }
        }
        TEST_OPENED_FOLDERS.with(|slot| *slot.borrow_mut() = Some(Vec::new()));
        let _reset = Reset;
        let out = f();
        let opened = TEST_OPENED_FOLDERS
            .with(|slot| slot.borrow_mut().take())
            .unwrap_or_default();
        (out, opened)
    }

    #[test]
    #[ignore = "daily"]
    fn open_url_shows_confirm_link_for_http_and_https_and_refuses_other_urls_and_servers() {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            game.options.headless = false;
            game.link_prompt = None;
            game.pending_mod_link.borrow_mut().take();
            let host: &dyn ClientHost = game;

            // Non-http(s) and malformed URLs are refused without queueing a prompt.
            for bad in [
                "file:///C:/Windows/System32/calc.exe",
                "ftp://example.com/file",
                "javascript:alert(1)",
                "https://",
                "http:no-slashes",
                "https://exa mple.com",
                "",
            ] {
                assert!(!host.open_url(bad), "{bad}");
            }
            assert!(game.pending_mod_link.borrow().is_none());

            // Valid https URL queues the confirmation prompt even if chat links are disabled.
            game.settings.chat_links = false;
            game.settings.chat_links_prompt = false;
            assert!((game as &dyn ClientHost).open_url("https://example.com/wiki"));
            // A second request while one is already queued is refused.
            assert!(!(game as &dyn ClientHost).open_url("https://example.com/other"));

            game.apply_pending_mod_link();
            assert_eq!(
                game.link_prompt.as_deref(),
                Some("https://example.com/wiki")
            );
            // A second request while the confirmation screen is open is refused.
            assert!(!(game as &dyn ClientHost).open_url("http://example.com/third"));

            // Dismissing via No clears the prompt and allows another request.
            game.answer_link_prompt(false);
            assert!(game.link_prompt.is_none());

            // The server-link confirmation screen (`Screen::ConfirmLink`) also blocks stacking.
            let prev_screen = game.screen;
            game.screen = Screen::ConfirmLink;
            assert!(!(game as &dyn ClientHost).open_url("https://example.com/stacked"));
            game.screen = prev_screen;

            // Opening the prompt releases held movement keys so the player stops walking behind it.
            game.keys.press(
                winit::keyboard::KeyCode::KeyW,
                horizon_client::held::Source::Keyboard,
            );
            assert!((game as &dyn ClientHost).open_url("http://example.com/donate"));
            game.apply_pending_mod_link();
            assert_eq!(
                game.link_prompt.as_deref(),
                Some("http://example.com/donate")
            );
            assert!(!game.keys.raw(&winit::keyboard::KeyCode::KeyW));
            game.answer_link_prompt(false);

            // Server, splitscreen guest, and headless modes do nothing.
            let prev_role = game.options.execution_role;
            for role in [
                ExecutionRole::DedicatedServer,
                ExecutionRole::IntegratedServer,
            ] {
                game.options.execution_role = role;
                assert!(!(game as &dyn ClientHost).open_url("https://example.com"));
            }
            game.options.execution_role = prev_role;

            game.options.split_guest = true;
            assert!(!(game as &dyn ClientHost).open_url("https://example.com"));
            game.options.split_guest = false;

            game.options.headless = true;
            assert!(!(game as &dyn ClientHost).open_url("https://example.com"));
            game.options.headless = false;
        });
    }

    #[test]
    #[ignore = "daily"]
    fn open_folder_opens_only_the_calling_mods_folders_and_screenshots_on_client() {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            let scratch = std::env::temp_dir()
                .join(format!("horizon-mod-open-folder-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&scratch);
            std::fs::create_dir_all(&scratch).unwrap();
            let prev_dir = std::env::current_dir().unwrap();
            std::env::set_current_dir(&scratch).unwrap();

            struct RestoreDir(PathBuf, PathBuf);
            impl Drop for RestoreDir {
                fn drop(&mut self) {
                    let _ = std::env::set_current_dir(&self.0);
                    let _ = std::fs::remove_dir_all(&self.1);
                }
            }
            let _restore = RestoreDir(prev_dir, scratch);

            game.options.headless = false;

            // Outside a mod call, Config and Data are refused; Screenshots still works.
            let (_, opened) = capture_opened_folders(|| {
                assert!(!ScreensClientHost::open_folder(game, ClientFolder::Config));
                assert!(!ScreensClientHost::open_folder(game, ClientFolder::Data));
                assert!(ScreensClientHost::open_folder(
                    game,
                    ClientFolder::Screenshots
                ));
            });
            assert_eq!(
                opened,
                vec![horizon_client::logging::player_dir().join("screenshots")]
            );
            assert!(opened[0].is_dir());

            // Inside a mod call, Config and Data resolve to that mod's own folders and are created.
            let (_, opened) = capture_opened_folders(|| {
                as_mod("example_mod", || {
                    assert!(ScreensClientHost::open_folder(game, ClientFolder::Config));
                    assert!(ScreensClientHost::open_folder(game, ClientFolder::Data));
                });
            });
            let expected_config = Game::game_dir().join("config").join("example_mod");
            let expected_data = Game::game_dir()
                .join("horizon-mod-data")
                .join("example_mod");
            assert_eq!(opened, vec![expected_config.clone(), expected_data.clone()]);
            assert!(expected_config.is_dir());
            assert!(expected_data.is_dir());

            // Server and headless modes do nothing and open no folders.
            let prev_role = game.options.execution_role;
            let (_, opened) = capture_opened_folders(|| {
                as_mod("example_mod", || {
                    game.options.execution_role = ExecutionRole::DedicatedServer;
                    assert!(!ScreensClientHost::open_folder(game, ClientFolder::Config));
                    assert!(!ScreensClientHost::open_folder(game, ClientFolder::Data));
                    assert!(!ScreensClientHost::open_folder(
                        game,
                        ClientFolder::Screenshots
                    ));
                    game.options.execution_role = prev_role;

                    game.options.headless = true;
                    assert!(!ScreensClientHost::open_folder(game, ClientFolder::Config));
                    assert!(!ScreensClientHost::open_folder(
                        game,
                        ClientFolder::Screenshots
                    ));
                    game.options.headless = false;
                });
            });
            assert!(opened.is_empty());
        });
    }
}
