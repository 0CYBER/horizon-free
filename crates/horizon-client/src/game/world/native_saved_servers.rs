//! `host.saved_servers()`, `add_saved_server` and `remove_saved_server`: a client mod reads and changes the
//! player's Multiplayer list (`ServerList`). Only the calling mod's own `[native] saved_servers` grants them.
use super::*;
use horizon_client::multiplayer::saved::{self, Refusal};
use horizon_client::title::Mode;
use mod_api::{SavedServer, SavedServersError};

fn refused(refusal: Refusal) -> SavedServersError {
    match refusal {
        Refusal::Busy => SavedServersError::Busy,
        Refusal::Name => SavedServersError::InvalidName,
        Refusal::Address => SavedServersError::InvalidAddress,
        Refusal::AlreadySaved => SavedServersError::AlreadySaved,
        Refusal::NotFound => SavedServersError::NotFound,
        Refusal::File(error) => {
            log::warn!("could not read or change the saved servers for a mod: {error}");
            SavedServersError::File
        }
    }
}

impl Game<'_> {
    fn saved_servers_granted(&self) -> std::result::Result<(), SavedServersError> {
        self.native_grant(|native| native.saved_servers)
            .map(drop)
            .ok_or(SavedServersError::NotPermitted)
    }

    /// The multiplayer screen that is up on the title, or under a mod's own screen there.
    fn open_multiplayer_screen(&mut self) -> Option<&mut horizon_client::multiplayer::Screen> {
        match self.title.as_mut().map(|title| &mut title.mode) {
            Some(Mode::Multiplayer(screen)) => Some(screen),
            _ => None,
        }
    }

    /// For a client mod: the servers the Multiplayer list shows.
    pub(in crate::game) fn saved_servers(
        &self,
    ) -> std::result::Result<Vec<SavedServer>, SavedServersError> {
        self.saved_servers_granted()?;
        let shown = saved::read(&Self::game_dir().join("saves"))
            .map_err(|error| refused(Refusal::File(error)))?;
        Ok(shown
            .into_iter()
            .map(|entry| SavedServer::new(entry.name, entry.ip))
            .collect())
    }

    /// For a client mod: adds a server to the end of the Multiplayer list.
    pub(in crate::game) fn add_saved_server(
        &mut self,
        server: &SavedServer,
    ) -> std::result::Result<(), SavedServersError> {
        self.saved_servers_granted()?;
        let saves = Self::game_dir().join("saves");
        let open = self.open_multiplayer_screen();
        saved::add(&saves, open, &server.name, &server.address).map_err(refused)
    }

    /// For a client mod: takes a server off the Multiplayer list.
    pub(in crate::game) fn remove_saved_server(
        &mut self,
        server: &SavedServer,
    ) -> std::result::Result<(), SavedServersError> {
        self.saved_servers_granted()?;
        let saves = Self::game_dir().join("saves");
        let open = self.open_multiplayer_screen();
        saved::remove(&saves, open, &server.name, &server.address).map_err(refused)
    }
}
