//! The saved servers for a mod (`host.saved_servers()` and its add and remove): servers.dat read and changed as
//! the Multiplayer screens do, and a list that is open shows the change. A file that can't be read in full is
//! never written.
use super::{Ping, Screen, ping_all, servers_file};
use crate::clipboard::is_allowed_chat_character;
use horizon_protocol::servers::{self, ServerEntry, ServerList};
use std::path::Path;

/// The longest name and address Add Server takes (`EditBox.maxLength`, UTF-16 units).
const MAX_LENGTH: usize = 128;

/// Why a change to the saved servers did nothing.
#[derive(Debug)]
pub enum Refusal {
    /// The player is editing, deleting or dragging a saved server.
    Busy,
    Name,
    Address,
    AlreadySaved,
    NotFound,
    /// servers.dat could not be read in full, or written.
    File(std::io::Error),
}

impl From<std::io::Error> for Refusal {
    fn from(error: std::io::Error) -> Self {
        Self::File(error)
    }
}

/// The servers the Multiplayer list shows, in its order.
pub fn read(saves: &Path) -> std::io::Result<Vec<ServerEntry>> {
    let _guard = servers::lock();
    Ok(ServerList::load_for_update(&servers_file(saves))?.shown)
}

/// Adds a server as Add Server's Done does. `open` is the multiplayer screen that is up, if any.
pub fn add(
    saves: &Path,
    open: Option<&mut Screen>,
    name: &str,
    address: &str,
) -> Result<(), Refusal> {
    let (name, address) = (name.trim(), address.trim());
    let fits = |text: &str| {
        text.encode_utf16().count() <= MAX_LENGTH && text.chars().all(is_allowed_chat_character)
    };
    if !fits(name) {
        return Err(Refusal::Name);
    }
    if !fits(address) || !servers::is_valid_address(address) {
        return Err(Refusal::Address);
    }
    change(saves, open, |list| {
        if position(&list.shown, name, address).is_some() {
            return Err(Refusal::AlreadySaved);
        }
        list.add_shown(ServerEntry::new(name, address));
        Ok(None)
    })
}

/// Removes the first shown server with this name and address. `open` as for [`add`].
pub fn remove(
    saves: &Path,
    open: Option<&mut Screen>,
    name: &str,
    address: &str,
) -> Result<(), Refusal> {
    change(saves, open, |list| {
        let row = position(&list.shown, name, address).ok_or(Refusal::NotFound)?;
        list.shown.remove(row);
        Ok(Some(row))
    })
}

fn position(shown: &[ServerEntry], name: &str, address: &str) -> Option<usize> {
    shown
        .iter()
        .position(|entry| entry.name == name && entry.ip == address)
}

/// Saves what `apply` does to the list; it returns the row it removed, if any.
fn change(
    saves: &Path,
    open: Option<&mut Screen>,
    apply: impl FnOnce(&mut ServerList<'_>) -> Result<Option<usize>, Refusal>,
) -> Result<(), Refusal> {
    if open.as_deref().is_some_and(Screen::holds_a_row) {
        return Err(Refusal::Busy);
    }
    let file = servers_file(saves);
    let (shown, removed) = {
        let _guard = servers::lock();
        let mut list = ServerList::load_for_update(&file)?;
        let removed = apply(&mut list)?;
        let shown = list.shown.clone();
        list.save()?;
        (shown, removed)
    };
    if let Some(screen) = open {
        screen.show_saved(shown, removed, &file);
    }
    Ok(())
}

impl Screen {
    /// Whether this screen keeps a place in the saved list that a change from outside would move: the row being
    /// edited, the one the player is asked about deleting, or the one being dragged.
    fn holds_a_row(&self) -> bool {
        matches!(
            self,
            Self::Edit { index: Some(_), .. }
                | Self::ConfirmDelete { .. }
                | Self::List { held: Some(_), .. }
        )
    }

    /// Shows `now` in an open list, whose own copy would otherwise be saved over it by the next move or delete.
    /// The selection stays on its row (two rows can be the same server) or LAN game, and only servers new to the
    /// list are pinged. `removed` is the row that went.
    fn show_saved(&mut self, now: Vec<ServerEntry>, removed: Option<usize>, file: &Path) {
        let Self::List {
            servers,
            selected,
            save_error,
            pings,
            icons,
            ..
        } = self
        else {
            return;
        };
        *selected = selected.and_then(|row| {
            let Some(server) = servers.get(row) else {
                return Some(row - servers.len() + now.len());
            };
            let row = match removed {
                Some(gone) if gone == row => return None,
                Some(gone) if gone < row => row - 1,
                _ => row,
            };
            // Another program may have changed the file since this list read it.
            now.get(row)
                .filter(|entry| entry.name == server.name && entry.ip == server.ip)
                .map(|_| row)
                .or_else(|| position(&now, &server.name, &server.ip))
        });
        let mut new: Vec<ServerEntry> = now
            .iter()
            .filter(|entry| servers.iter().all(|old| old.ip != entry.ip))
            .cloned()
            .collect();
        // A server removed and added again: its old icon goes, and a ping still under way answers for it.
        new.retain(|entry| {
            icons.lock().unwrap().remove(&entry.ip);
            !matches!(pings.lock().unwrap().get(&entry.ip), Some(Ping::Pinging))
        });
        *servers = now;
        *save_error = false;
        ping_all(&new, pings, icons, file);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// A game folder whose list shows `rows` (name and address) and hides `hidden`.
    fn folder(rows: &[(&str, &str)], hidden: &[ServerEntry]) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let saves = dir.path().join("saves");
        let shown: Vec<_> = rows
            .iter()
            .map(|(name, ip)| ServerEntry::new(name, ip))
            .collect();
        servers::save_all(&servers_file(&saves), &shown, hidden).unwrap();
        (dir, saves)
    }

    fn rows(servers: &[ServerEntry]) -> Vec<(&str, &str)> {
        servers
            .iter()
            .map(|entry| (entry.name.as_str(), entry.ip.as_str()))
            .collect()
    }

    /// An open list as [`Screen::list`] leaves it, with nothing pinged.
    fn list(saves: &Path, selected: Option<usize>) -> Screen {
        Screen::List {
            servers: read(saves).unwrap(),
            selected,
            save_error: false,
            pings: Default::default(),
            icons: Default::default(),
            lan: crate::lan::discovery::Scanner::for_tests(Vec::new()),
            scroll: Default::default(),
            held: None,
        }
    }

    #[test]
    fn an_open_list_follows_a_mods_changes_and_keeps_its_selection() {
        let (_dir, saves) = folder(&[("A", "127.0.0.1:1"), ("B", "127.0.0.1:2")], &[]);
        let mut open = list(&saves, Some(1));
        add(&saves, Some(&mut open), " Pack ", " 127.0.0.1:3 ").unwrap();
        remove(&saves, Some(&mut open), "A", "127.0.0.1:1").unwrap();
        let expected = [("B", "127.0.0.1:2"), ("Pack", "127.0.0.1:3")];
        let Screen::List {
            servers, selected, ..
        } = &mut open
        else {
            unreachable!()
        };
        assert_eq!(rows(servers), expected);
        assert_eq!(*selected, Some(0), "B is still the selected server");
        // The player's next move saves the screen's own copy: the mod's changes stay.
        assert!(super::super::swap_servers(&saves, servers, 0, 1));
        assert_eq!(
            rows(&read(&saves).unwrap()),
            [("Pack", "127.0.0.1:3"), ("B", "127.0.0.1:2")]
        );
    }

    #[test]
    fn a_selection_among_equal_rows_stays_on_its_own_row() {
        let twin = ("Twin", "127.0.0.1:1");
        // The row selected of three equal ones, then where it is once the first is removed. Row 3 is a LAN game.
        for (before, after) in [(0, None), (1, Some(0)), (2, Some(1)), (3, Some(2))] {
            let (_dir, saves) = folder(&[twin; 3], &[]);
            let mut open = list(&saves, Some(before));
            remove(&saves, Some(&mut open), twin.0, twin.1).unwrap();
            assert!(matches!(open, Screen::List { selected, .. } if selected == after));
        }
        for (before, after) in [(0, 0), (1, 1), (2, 2), (3, 4)] {
            let (_dir, saves) = folder(&[twin; 3], &[]);
            let mut open = list(&saves, Some(before));
            add(&saves, Some(&mut open), "B", "127.0.0.1:2").unwrap();
            assert!(matches!(open, Screen::List { selected, .. } if selected == Some(after)));
        }
    }

    #[test]
    fn a_server_added_again_starts_without_its_old_icon() {
        let (_dir, saves) = folder(&[("A", "127.0.0.1:1")], &[]);
        let mut open = list(&saves, None);
        let Screen::List { icons, .. } = &open else {
            unreachable!()
        };
        let icons = icons.clone();
        icons
            .lock()
            .unwrap()
            .insert("127.0.0.1:1".into(), Default::default());
        remove(&saves, Some(&mut open), "A", "127.0.0.1:1").unwrap();
        add(&saves, Some(&mut open), "A", "127.0.0.1:1").unwrap();
        assert!(icons.lock().unwrap().is_empty());
    }

    #[test]
    fn refused_changes_leave_the_file_as_it_was() {
        let (_dir, saves) = folder(&[("A", "a.example"), ("B", "b.example")], &[]);
        let file = servers_file(&saves);
        let before = std::fs::read(&file).unwrap();
        let mut edit = Screen::Edit {
            index: Some(1),
            name: "B".into(),
            address: "b.example".into(),
            focus: 0,
            packs: None,
            save_error: false,
        };
        // Its Done writes row 1, which would be another server once A is gone.
        assert!(matches!(
            remove(&saves, Some(&mut edit), "A", "a.example"),
            Err(Refusal::Busy)
        ));
        assert!(matches!(
            add(&saves, None, "A", "a.example"),
            Err(Refusal::AlreadySaved)
        ));
        assert!(matches!(
            add(&saves, None, "C", "not a:port"),
            Err(Refusal::Address)
        ));
        assert!(matches!(
            add(&saves, None, "§cC", "c.example"),
            Err(Refusal::Name)
        ));
        assert!(matches!(
            remove(&saves, None, "A", "b.example"),
            Err(Refusal::NotFound)
        ));
        assert_eq!(std::fs::read(&file).unwrap(), before);

        // A list that can't be read in full is neither reported as empty nor written over.
        std::fs::write(&file, &before[..before.len() - 4]).unwrap();
        let cut = std::fs::read(&file).unwrap();
        assert!(read(&saves).is_err());
        assert!(matches!(
            add(&saves, None, "C", "c.example"),
            Err(Refusal::File(_))
        ));
        assert_eq!(std::fs::read(&file).unwrap(), cut);
    }

    #[test]
    fn adding_a_directly_joined_server_keeps_its_pack_answer() {
        let mut joined = ServerEntry::new("Minecraft Server", "c.example");
        joined.accept_textures = Some(true);
        let (_dir, saves) = folder(&[("A", "a.example")], &[joined]);
        add(&saves, None, "Pack", "c.example").unwrap();
        let (shown, hidden) = servers::load_all(&servers_file(&saves));
        assert_eq!(rows(&shown), [("A", "a.example"), ("Pack", "c.example")]);
        assert_eq!(shown[1].accept_textures, Some(true));
        assert!(hidden.is_empty());
    }
}
