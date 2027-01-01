//! A saved player file (`players/data/<uuid>.dat`) read and written whole for native server mods,
//! for a player who is not online: the vanilla player compound `PlayerDataStorage` keeps. An
//! older file is upgraded to the current format as it is read (`read_player_dat`), so the
//! compound returned here carries the current `DataVersion`, and writing it back through
//! `set_offline_player_data` rewrites the file in the current format.
use super::{Game, native_inventories::with_offline_inventory_locks};
use horizon_client::{
    lan::{Shared, playerdata},
    save::{read_player_dat, write_dat_fenced},
};
use horizon_core::nbt::{Compound, Tag};
use mod_api::OfflinePlayerDataRefusal;

impl Game<'_> {
    /// Whether the player `uuid` is on the server: the host's own player, a guest here, or anyone in any region
    /// whose file is theirs (`Shared::has_player`): one still logging in, or who left and is not saved yet.
    fn offline_player_online(&self, uuid: u128) -> bool {
        // The owner is not in the hub's guests, and `player` skips them while a guest is acting.
        self.level.player_uuid.map(playerdata::ints_uuid) == Some(uuid)
            || self.player(uuid).is_some()
            || self.lan.as_ref().is_some_and(|host| {
                host.hub.guests.iter().any(|g| g.uuid == uuid)
                    || host.hub.lan.shared.has_player(uuid)
            })
    }

    /// The player file of `uuid` as a compound, None for no file, a file that is not a compound,
    /// a client or a remote world.
    pub(super) fn offline_player_data(&self, uuid: u128) -> Option<Compound> {
        if self.remote.is_some() {
            return None;
        }
        match read_player_dat(&playerdata::path(&self.world_root, uuid))? {
            Tag::Compound(data) => Some(data),
            _ => None,
        }
    }

    /// Replaces the player file of `uuid` with `data`, refusing while the player is connected.
    pub(super) fn set_offline_player_data(
        &mut self,
        uuid: u128,
        data: Compound,
    ) -> Result<(), OfflinePlayerDataRefusal> {
        if self.remote.is_some() || self.lan.is_none() {
            return Err(OfflinePlayerDataRefusal::NoServer);
        }
        if self.offline_player_online(uuid) {
            return Err(OfflinePlayerDataRefusal::Online);
        }
        playerdata::directory(&self.world_root);
        let path = playerdata::path(&self.world_root, uuid);
        // In turn with whoever else changes the file, and never one that a login has read meanwhile, nor from a
        // region that the watchdog has let go.
        let written = with_offline_inventory_locks(&self.world_root, &[uuid], || {
            write_dat_fenced(&path, Tag::Compound(data), false, || {
                !self.offline_player_online(uuid) && !self.region_abandoned()
            })
        });
        match written {
            Ok(true) => Ok(()),
            Ok(false) => Err(OfflinePlayerDataRefusal::Online),
            Err(_) => Err(OfflinePlayerDataRefusal::Write),
        }
    }

    /// The compound a player new to the world gets: empty inventory, the Overworld spawn, the
    /// last known name Bukkit-style, the default state a first join starts from.
    fn fresh_player_tag(&self, uuid: u128, name: &str) -> Tag {
        let mut extra = Compound::new();
        let mut bukkit = Compound::new();
        bukkit.insert("lastKnownName".into(), Tag::String(name.into()));
        extra.insert("bukkit".into(), Tag::Compound(bukkit));
        let level = horizon_client::save::Level {
            player_uuid: Some(playerdata::uuid_ints(uuid)),
            health: 20.0,
            food: 20,
            saturation: 5.0,
            game_mode: self.level.game_mode,
            dimension: "minecraft:overworld".into(),
            position: self
                .level
                .world_spawn
                .map(|[x, y, z]| [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5]),
            player_extra: Some(Tag::Compound(extra)),
            ..horizon_client::save::Level::default()
        };
        level.player_tag()
    }

    /// Writes a fresh player file for `uuid`, refusing when one exists or the player is connected.
    pub(super) fn create_offline_player_data(
        &mut self,
        uuid: u128,
        name: &str,
    ) -> Result<(), OfflinePlayerDataRefusal> {
        let Some(host) = self.lan.as_ref().filter(|_| self.remote.is_none()) else {
            return Err(OfflinePlayerDataRefusal::NoServer);
        };
        if self.offline_player_online(uuid) {
            return Err(OfflinePlayerDataRefusal::Online);
        }
        create_player_file(
            &self.world_root,
            uuid,
            self.fresh_player_tag(uuid, name),
            &host.hub.lan.shared,
            || self.offline_player_online(uuid) || self.region_abandoned(),
        )
    }
}

fn create_player_file(
    world: &std::path::Path,
    uuid: u128,
    tag: Tag,
    shared: &Shared,
    online: impl Fn() -> bool,
) -> Result<(), OfflinePlayerDataRefusal> {
    let path = playerdata::path(world, uuid);
    let backup = path.with_extension("dat_old");
    let refusal = std::cell::Cell::new(OfflinePlayerDataRefusal::Write);
    // Check again under the rename lock. A login holds a place before its guest is visible.
    let allow = || {
        let reason = match (path.try_exists(), backup.try_exists()) {
            _ if online() || shared.has_player(uuid) => OfflinePlayerDataRefusal::Online,
            (Ok(false), Ok(false)) => return true,
            (Ok(true), _) | (_, Ok(true)) => OfflinePlayerDataRefusal::Exists,
            _ => OfflinePlayerDataRefusal::Write,
        };
        refusal.set(reason);
        false
    };
    match write_dat_fenced(&path, tag, false, allow) {
        Ok(true) => Ok(()),
        Ok(false) => Err(refusal.into_inner()),
        Err(_) => Err(OfflinePlayerDataRefusal::Write),
    }
}

#[cfg(test)]
mod tests {
    use super::super::native_entity_refs::tests::with_game;
    use super::*;
    use horizon_client::lan::{Lan, NetConfig, conn::MEMORY_ADDRESS, data::SyncData};
    use horizon_client::save::write_dat;
    use std::sync::Arc;

    fn server() -> Lan {
        let config = NetConfig {
            announce: false,
            listen: false,
            ..NetConfig::loopback(0, "Test".into(), 4)
        };
        Lan::start_with(Arc::new(SyncData::empty()), config).unwrap()
    }

    #[test]
    fn a_login_holding_a_place_before_joining_refuses_creation() {
        let dir = tempfile::tempdir().unwrap();
        let lan = server();
        let region = lan.detached();
        assert!(lan.shared.try_admit(MEMORY_ADDRESS, 42, "Guest").is_none());
        let tag = Tag::Compound(Compound::new());
        assert_eq!(
            create_player_file(dir.path(), 42, tag, &region.shared, || false),
            Err(OfflinePlayerDataRefusal::Online)
        );
        assert!(!playerdata::path(dir.path(), 42).exists());
    }

    #[test]
    fn concurrent_creators_of_one_player_file_have_one_winner() {
        let dir = tempfile::tempdir().unwrap();
        let path = playerdata::path(dir.path(), 42);
        let lan = server();
        let shared = &lan.shared;
        let start = std::sync::Barrier::new(2);
        let create = |score| {
            let mut data = Compound::new();
            data.insert("Score".into(), Tag::Int(score));
            start.wait();
            create_player_file(dir.path(), 42, Tag::Compound(data), shared, || false)
        };
        let winner = std::thread::scope(|scope| {
            let other = scope.spawn(|| create(1));
            match (create(2), other.join().unwrap()) {
                (Ok(()), Err(OfflinePlayerDataRefusal::Exists)) => 2,
                (Err(OfflinePlayerDataRefusal::Exists), Ok(())) => 1,
                results => panic!("expected one creator and one Exists: {results:?}"),
            }
        });
        let Some(Tag::Compound(data)) = read_player_dat(&path) else {
            panic!("missing player data");
        };
        assert_eq!(data.get(&"Score".into()), Some(&Tag::Int(winner)));
    }

    #[test]
    fn a_backup_alone_counts_as_an_existing_player_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = playerdata::path(dir.path(), 42);
        let backup = path.with_extension("dat_old");
        write_dat(&backup, Tag::Compound(Compound::new())).unwrap();
        let tag = Tag::Compound(Compound::new());
        assert_eq!(
            create_player_file(dir.path(), 42, tag, &server().shared, || false),
            Err(OfflinePlayerDataRefusal::Exists)
        );
        assert!(!path.exists());
    }

    /// A file that is not there reads None; a refused write leaves no file behind, and a file
    /// written as the save does reads back whole, with its values as they were.
    #[test]
    #[ignore = "daily"]
    fn an_offline_player_file_is_read_whole_and_refused_without_a_server() {
        with_game(|game| {
            let dir = tempfile::tempdir().unwrap();
            game.world_root = dir.path().into();
            let mut data = Compound::new();
            data.insert("Score".into(), Tag::Int(7));
            assert_eq!(game.offline_player_data(42), None, "no file yet");
            assert_eq!(
                game.set_offline_player_data(42, data.clone()),
                Err(OfflinePlayerDataRefusal::NoServer),
                "no server open",
            );
            assert!(!playerdata::path(dir.path(), 42).exists());
            playerdata::directory(dir.path());
            write_dat(&playerdata::path(dir.path(), 42), Tag::Compound(data)).unwrap();
            let read = game.offline_player_data(42).unwrap();
            assert_eq!(read.get(&"Score".into()), Some(&Tag::Int(7)));
            assert_eq!(game.offline_player_data(43), None, "another UUID");
        });
    }

    /// A connected guest and the host's own player (while a guest is acting) are refused with
    /// `Online` and their files are untouched; another UUID is written and reads back, and a
    /// second write replaces it whole.
    #[test]
    #[ignore = "daily"]
    fn an_offline_player_file_is_refused_for_the_guest_and_the_owner_and_written_for_others() {
        use super::super::native_entity_refs::tests::bind_acting_guest;
        const OWNER: u128 = 11;
        const GUEST: u128 = 77;
        let score = |n| {
            let mut data = Compound::new();
            data.insert("Score".into(), Tag::Int(n));
            data
        };
        with_game(|game| {
            let dir = tempfile::tempdir().unwrap();
            game.world_root = dir.path().into();
            game.lan_acting = Some(5);
            game.lan_acting_entity = Some(30);
            game.lan_acting_uuid = Some(GUEST);
            game.lan_acting_name = Some("Guest".into());
            game.level.player_uuid = Some(playerdata::uuid_ints(OWNER));
            game.player = Some(
                horizon_client::motion::PlayerMotion::new(
                    game.motion,
                    horizon_core::geometry::Vec3::new(0.0, 65.0, 0.0),
                )
                .unwrap(),
            );
            game.player.as_mut().unwrap().entity_id = 30;
            bind_acting_guest(game);
            for uuid in [OWNER, GUEST] {
                assert_eq!(
                    game.set_offline_player_data(uuid, score(1)),
                    Err(OfflinePlayerDataRefusal::Online),
                    "{uuid} is connected",
                );
                assert!(!playerdata::path(dir.path(), uuid).exists());
            }
            game.set_offline_player_data(42, score(1)).unwrap();
            game.set_offline_player_data(42, score(2)).unwrap();
            let read = game.offline_player_data(42).unwrap();
            assert_eq!(read.get(&"Score".into()), Some(&Tag::Int(2)));
        });
    }

    /// A fresh file is refused with no server, for a connected player and for a UUID that has a
    /// file; otherwise it is written with an empty inventory, the spawn and the last known name.
    #[test]
    #[ignore = "daily"]
    fn a_fresh_offline_player_file_is_created_once_for_a_player_who_never_joined() {
        use super::super::native_entity_refs::tests::bind_acting_guest;
        const GUEST: u128 = 77;
        with_game(|game| {
            let dir = tempfile::tempdir().unwrap();
            game.world_root = dir.path().into();
            assert_eq!(
                game.create_offline_player_data(42, "Nobody"),
                Err(OfflinePlayerDataRefusal::NoServer),
            );
            assert!(!playerdata::path(dir.path(), 42).exists());
            game.lan_acting = Some(5);
            game.lan_acting_entity = Some(30);
            game.lan_acting_uuid = Some(GUEST);
            game.lan_acting_name = Some("Guest".into());
            game.player = Some(
                horizon_client::motion::PlayerMotion::new(
                    game.motion,
                    horizon_core::geometry::Vec3::new(0.0, 65.0, 0.0),
                )
                .unwrap(),
            );
            game.player.as_mut().unwrap().entity_id = 30;
            bind_acting_guest(game);
            game.level.world_spawn = Some([10, 64, -4]);
            assert_eq!(
                game.create_offline_player_data(GUEST, "Guest"),
                Err(OfflinePlayerDataRefusal::Online),
            );
            game.create_offline_player_data(42, "Nobody").unwrap();
            let data = game.offline_player_data(42).unwrap();
            let Some(Tag::Compound(bukkit)) = data.get(&"bukkit".into()) else {
                panic!("no bukkit compound: {data:?}");
            };
            assert_eq!(
                bukkit.get(&"lastKnownName".into()),
                Some(&Tag::String("Nobody".into())),
            );
            assert_eq!(data.get(&"Inventory".into()), Some(&Tag::List(Vec::new())),);
            let Some(Tag::List(pos)) = data.get(&"Pos".into()) else {
                panic!("no Pos: {data:?}");
            };
            assert_eq!(pos.len(), 3);
            assert_eq!(
                game.create_offline_player_data(42, "Other"),
                Err(OfflinePlayerDataRefusal::Exists),
                "a second create never replaces the file",
            );
        });
    }
}
