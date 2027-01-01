//! A player's thrown ender pearls go with them (`ServerPlayer.enderPearls`): when they
//! leave, the pearls are saved in their file and leave the world
//! (`PlayerList.remove`, `ServerPlayer.saveEnderPearls`); at login they are spawned
//! again, each with an `ENDER_PEARL` ticket on its chunk
//! (`ServerPlayer.loadAndSpawnEnderPearls`). So a stasis chamber's pearl stays out of
//! reach while its owner is away, and it is still there when they come back.
use super::{Dim, Game};
use crate::game::native_inventories::with_offline_inventory_locks;
use crate::game::region_tasks::SERVER;
use horizon_client::{
    entity_nbt,
    lan::{guest::Guest, playerdata},
    projectiles::{Projectile, ProjectileKind},
};
use horizon_core::nbt::Tag;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

/// `ServerPlayer.saveEnderPearls`' list in the player's file.
const PEARLS: &str = "ender_pearls";
/// The level each saved pearl was in (`Level.RESOURCE_KEY_CODEC`).
const DIMENSION: &str = "ender_pearl_dimension";

/// A pearl from a player's file that waits for its chunk to load: it joins its
/// level then, as an entity added to a section that is not loaded yet only
/// ticks once its chunk is. Its `ENDER_PEARL` ticket loads the chunk.
pub(super) struct WaitingPearl {
    pub(super) owner: [i32; 4],
    /// The connection of the login that brought it back.
    pub(super) conn: u32,
    pub(super) dim: Dim,
    pub(super) chunk: (i32, i32),
    pub(super) tag: Tag,
}

impl WaitingPearl {
    /// Back in the form of the player's file.
    fn into_saved(self) -> Tag {
        let mut tag = self.tag;
        if let Tag::Compound(map) = &mut tag {
            map.insert(DIMENSION.into(), Tag::String(self.dim.id().into()));
        }
        tag
    }
}

/// Which players' files the games of one process are writing pearls into, and which are in the world.
/// A player is `online` from the pearl load of their join to the leave that asks the other games for their
/// pearls; a game does not file the pearls of an online player, they are in the world as they are. `filed` holds
/// the players whose file got pearls from another game since they left, which their join then reads again, as
/// it read the file before those pearls were in it. One lock for both: games take turns, each reading the file
/// the one before wrote. Keyed by the world's folder, as several worlds can open in one process. The players
/// are spread over several of these by their UUID: a file that is stuck on the disk holds up few others.
#[derive(Default)]
struct PearlFiles {
    online: HashSet<(PathBuf, u128)>,
    filed: HashSet<(PathBuf, u128)>,
}

fn pearl_files(uuid: u128) -> MutexGuard<'static, PearlFiles> {
    static FILES: LazyLock<[Mutex<PearlFiles>; 64]> =
        LazyLock::new(|| std::array::from_fn(|_| Mutex::default()));
    let files = &FILES[(uuid % 64) as usize];
    files.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Adds to `list` the pearls of `more` that are not in it.
fn add_pearls(list: &mut Vec<Tag>, more: Vec<Tag>) {
    for pearl in more {
        let uuid = entity_nbt::uuid(&pearl);
        if uuid.is_none() || list.iter().all(|p| entity_nbt::uuid(p) != uuid) {
            list.push(pearl);
        }
    }
}

/// The ender pearls `owner` threw (`ThrownEnderpearl.registerToCurrentOwner`
/// names them by the owner's UUID).
fn thrown_by(owner: [i32; 4]) -> impl Fn(&Projectile) -> bool {
    move |p| matches!(p.kind, ProjectileKind::EnderPearl) && p.owner_uuid == Some(owner)
}

impl Game<'_> {
    /// `PlayerList.remove`'s ender pearls: `save(player)` writes each pearl the
    /// player threw, in every level, into their file (`ServerPlayer.saveEnderPearls`:
    /// `ender_pearls`, each with its `ender_pearl_dimension`), then each leaves its
    /// level (`setRemoved(UNLOADED_WITH_PLAYER)`, which its chunk does not save).
    /// Pearls from their file still waiting for a chunk go back into it.
    pub(super) fn take_ender_pearls(&mut self, guest: &mut Guest) {
        if !guest.placed || !guest.participates_in_player_simulation() {
            return;
        }
        let mut saved = self.take_pearls_of(playerdata::uuid_ints(guest.uuid));
        // One that waits for its chunk in another game has not left the file yet.
        if let Some(Tag::List(waiting)) = guest.saved.as_ref().and_then(|file| file.get(PEARLS)) {
            add_pearls(&mut saved, waiting.clone());
        }
        // `saveEnderPearls` writes the list only when the player has a pearl.
        if saved.is_empty() {
            if let Some(Tag::Compound(file)) = &mut guest.saved {
                file.remove(&PEARLS.into());
            }
            return;
        }
        let file = guest
            .saved
            .get_or_insert_with(|| Tag::Compound(Default::default()));
        if let Tag::Compound(file) = file {
            file.insert(PEARLS.into(), Tag::List(saved));
        }
    }

    /// The pearls `owner` threw that this game holds, in every level it has open and still waiting for their
    /// chunks, saved as [`Self::take_ender_pearls`] does, and out of the world.
    fn take_pearls_of(&mut self, owner: [i32; 4]) -> Vec<Tag> {
        let mut saved = Vec::new();
        if let Some(host) = self.lan.as_mut() {
            let (theirs, others) = std::mem::take(&mut host.ender_pearls)
                .into_iter()
                .partition::<Vec<_>, _>(|w| w.owner == owner);
            host.ender_pearls = others;
            saved.extend(theirs.into_iter().map(WaitingPearl::into_saved));
        }
        let theirs = thrown_by(owner);
        let back = self.dim;
        let mut dims = Vec::new();
        if self.creatures.projectiles.iter().any(&theirs) {
            dims.push(back);
        }
        dims.extend(self.parked_levels_with_projectile(&theirs));
        for dim in dims {
            if dim != self.dim
                && let Err(e) = self.enter_level(dim)
            {
                log::error!("could not open {}: {e}", dim.id());
                continue;
            }
            saved.extend(self.take_ender_pearls_here(&theirs));
        }
        if self.dim != back
            && let Err(e) = self.enter_level(back)
        {
            log::error!("could not reopen {}: {e}", back.id());
        }
        saved
    }

    /// With regions on, the pearls a leaving player threw may be held by any game of the server: each of the
    /// others is asked, once the player's file is written, to put the ones it holds into it
    /// ([`Self::file_pearls_of`]) and take them out of its level. The player is no longer in the world from here,
    /// so a game that runs this after they joined again leaves their pearls where they are.
    pub(super) fn ask_other_games_for_pearls(&self, uuid: u128) {
        pearl_files(uuid)
            .online
            .remove(&(self.world_root.clone(), uuid));
        let tasks = std::sync::Arc::clone(&self.regions.tasks);
        let me = self.regions.link.as_ref().map_or(SERVER, |l| l.id);
        let mut games = tasks.live();
        if !games.contains(&SERVER) {
            games.push(SERVER);
        }
        for game in games.into_iter().filter(|&g| g != me) {
            tasks.region(
                game,
                move |w| w.file_pearls_of(uuid),
                self.regions.abandoned.as_deref(),
            );
        }
    }

    /// The pearls of the player `uuid`, who has left, that this game holds go into the end of the `ender_pearls`
    /// of their file and out of the world. A file that does not read keeps them in it.
    pub(super) fn file_pearls_of(&mut self, uuid: u128) {
        let owner = playerdata::uuid_ints(uuid);
        let held = self
            .lan
            .as_ref()
            .is_some_and(|h| h.ender_pearls.iter().any(|w| w.owner == owner))
            || self.holds_pearl_of(&thrown_by(owner));
        if !held {
            return;
        }
        // Games take turns: each reads the file the one before wrote.
        let mut files = pearl_files(uuid);
        let key = (self.world_root.clone(), uuid);
        // They joined again before this ran: their pearls are theirs in the world, not in a file they have read.
        if files.online.contains(&key) || self.region_abandoned() {
            return;
        }
        let file = playerdata::path(&self.world_root, uuid);
        let Some(readable) = horizon_client::save::read_dat(&file) else {
            log::warn!(
                "{} does not read: its pearls stay in the world",
                file.display()
            );
            return;
        };
        let mut saved = self.take_pearls_of(owner);
        if saved.is_empty() {
            return;
        }
        let abandoned = self.regions.abandoned.as_deref();
        // In turn with a mod that changes the file (`native_inventories`), and read again then: what the mod wrote
        // stays in it.
        let written = with_offline_inventory_locks(&self.world_root, &[uuid], || {
            let mut tag = horizon_client::save::read_dat(&file).unwrap_or(readable);
            if let Tag::Compound(map) = &mut tag {
                match map.get_mut(&PEARLS.into()) {
                    // One that waited here is in it already.
                    Some(Tag::List(list)) => add_pearls(list, std::mem::take(&mut saved)),
                    _ => {
                        map.insert(PEARLS.into(), Tag::List(std::mem::take(&mut saved)));
                    }
                }
            }
            playerdata::write_fenced(&file, tag, false, abandoned)
        });
        match written {
            Ok(()) => {
                files.filed.insert(key);
            }
            Err(e) => log::warn!("Horizon: {} is not saved: {e}", file.display()),
        }
    }

    /// Whether a pearl `theirs` matches is in a level this game has open.
    fn holds_pearl_of(&self, theirs: &impl Fn(&Projectile) -> bool) -> bool {
        self.creatures.projectiles.iter().any(theirs)
            || !self.parked_levels_with_projectile(theirs).is_empty()
    }

    /// The pearls `theirs` matches in the level in place, saved with their level
    /// (`Entity.save`, then `ender_pearl_dimension`) and removed from it.
    fn take_ender_pearls_here(&mut self, theirs: &impl Fn(&Projectile) -> bool) -> Vec<Tag> {
        let ids: Vec<u32> = self
            .creatures
            .projectiles
            .iter()
            .filter(|p| theirs(p))
            .map(|p| p.id)
            .collect();
        let mut saved = Vec::new();
        for id in ids {
            let Some(i) = self.creatures.projectiles.iter().position(|p| p.id == id) else {
                continue;
            };
            let chunk = Self::chunk_of(self.creatures.projectiles[i].position);
            if let Some((_, mut tag)) = self.save_projectile(i, &HashSet::from([chunk])) {
                super::persist::write_attachments(&mut tag, id, &self.entity_attachments);
                if let Tag::Compound(map) = &mut tag {
                    map.insert(DIMENSION.into(), Tag::String(self.dim.id().into()));
                }
                saved.push(tag);
            }
            // `RemovalReason.UNLOADED_WITH_PLAYER`: it keeps its scores and its team.
            self.forget_entity(id);
            self.remove_projectile(id);
        }
        saved
    }

    /// `ServerPlayer.loadAndSpawnEnderPearls`, after `placeNewPlayer`
    /// (`PrepareSpawnTask.Ready.spawn`): each pearl the player's file holds joins
    /// the level it names (`loadAndSpawnEnderPearl`). Each leaves the file once it is
    /// in the world again, where the next save writes it anew: until its chunk is
    /// loaded it is in no level, and a save in between has it in the file.
    pub(super) fn load_and_spawn_ender_pearls(&mut self, conn: u32) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let Some(Some((uuid, pearls))) = host.hub.update_guest(conn, |g| {
            if !g.placed {
                return None;
            }
            let pearls = g.saved.as_ref().and_then(|file| file.get(PEARLS).cloned());
            Some((g.uuid, pearls))
        }) else {
            return;
        };
        let owner = playerdata::uuid_ints(uuid);
        // From here the player is in the world: a game that has not yet filed the pearls they left in it does
        // not, and the ones it filed after their file was read are in the file now, which is read again.
        let pearls = {
            let mut files = pearl_files(uuid);
            let key = (self.world_root.clone(), uuid);
            files.online.insert(key.clone());
            if files.filed.remove(&key) {
                horizon_client::save::read_dat(&playerdata::path(&self.world_root, uuid))
                    .and_then(|file| file.get(PEARLS).cloned())
                    .or(pearls)
            } else {
                pearls
            }
        };
        // `childrenListOrEmpty`: anything but a list holds no pearls.
        let pearls = match pearls {
            Some(Tag::List(pearls)) => pearls,
            _ => Vec::new(),
        };
        // One without a UUID could not be told from the others later.
        let waiting: Vec<Tag> = (pearls.iter())
            .filter(|pearl| entity_nbt::uuid(pearl).is_some())
            .cloned()
            .collect();
        if let Some(host) = self.lan.as_mut() {
            host.hub.update_guest(conn, |g| {
                if let Some(Tag::Compound(file)) = &mut g.saved {
                    if waiting.is_empty() {
                        file.remove(&PEARLS.into());
                    } else {
                        file.insert(PEARLS.into(), Tag::List(waiting));
                    }
                }
            });
        }
        for pearl in pearls {
            let pearl_uuid = entity_nbt::uuid(&pearl);
            if !self.load_and_spawn_ender_pearl(owner, conn, pearl) {
                self.pearl_left_file(owner, conn, pearl_uuid);
            }
        }
    }

    /// The pearl `pearl` of the player `owner` waits for no chunk any more: it leaves their file, in the game that holds
    /// them. Not once they have logged in again since `conn`: it may be in the file anew.
    fn pearl_left_file(&mut self, owner: [i32; 4], conn: u32, pearl: Option<[i32; 4]>) {
        let Some(pearl) = pearl else {
            return;
        };
        let player = playerdata::ints_uuid(owner);
        let here = (self.lan.as_ref())
            .and_then(|host| {
                host.hub
                    .guests
                    .iter()
                    .find(|g| g.uuid == player && g.placed)
            })
            .map(|g| g.conn);
        let Some(here) = here else {
            self.regions.tasks.entity(
                player,
                move |w| w.pearl_left_file(owner, conn, Some(pearl)),
                None,
                self.regions.abandoned.as_deref(),
            );
            return;
        };
        if here != conn {
            return;
        }
        if let Some(host) = self.lan.as_mut() {
            host.hub.update_guest(conn, |g| {
                let Some(Tag::Compound(file)) = &mut g.saved else {
                    return;
                };
                let key = PEARLS.into();
                if let Some(Tag::List(list)) = file.get_mut(&key) {
                    list.retain(|p| entity_nbt::uuid(p) != Some(pearl));
                    if list.is_empty() {
                        file.remove(&key);
                    }
                }
            });
        }
    }

    /// `ServerPlayer.loadAndSpawnEnderPearl`: the pearl loads into the level its
    /// `ender_pearl_dimension` names (`EntityType.loadEntityRecursive`, then
    /// `addWithUUID`), and `placeEnderPearlTicket` puts an `ENDER_PEARL` ticket of
    /// radius 2 on its chunk, so the chunk loads and ticks wherever it is. A pearl
    /// whose chunk is not loaded yet waits for it ([`WaitingPearl`]). False for one that no level takes.
    fn load_and_spawn_ender_pearl(&mut self, owner: [i32; 4], conn: u32, mut tag: Tag) -> bool {
        // `read(ender_pearl_dimension)` empty: nothing loads, and nothing is said.
        let Some(Tag::String(id)) = tag.get(DIMENSION) else {
            return false;
        };
        let id = id.to_string_lossy();
        // A resource location without a namespace is `minecraft`'s.
        let id = if id.contains(':') {
            id
        } else {
            format!("minecraft:{id}")
        };
        if let Tag::Compound(map) = &mut tag {
            map.remove(&DIMENSION.into());
        }
        if !self
            .lan
            .as_ref()
            .is_some_and(|host| host.hub.config.levels.has(&id))
        {
            log::warn!("Trying to load ender pearl without level ({id}) being loaded, skipping");
            return false;
        }
        if entity_nbt::position(&tag).is_none() {
            log::warn!("Failed to spawn player ender pearl in level ({id}), skipping");
            return false;
        }
        self.place_ender_pearl(owner, conn, Dim::from_id(&id), tag);
        true
    }

    /// The pearl `tag` of the player `owner` joins level `dim` in the game that owns its chunk
    /// (`tasks.owner`): with regions on, a region's ground is its game's, and this game is not always it.
    fn place_ender_pearl(&mut self, owner: [i32; 4], conn: u32, dim: Dim, tag: Tag) {
        let Some(at) = entity_nbt::position(&tag) else {
            return;
        };
        let chunk = Self::chunk_of(at);
        let owns = self.regions.tasks.owner(dim, chunk);
        let me = self.regions.link.as_ref().map_or(SERVER, |l| l.id);
        if owns != me {
            self.regions.tasks.region(
                owns,
                move |w| w.place_ender_pearl(owner, conn, dim, tag),
                self.regions.abandoned.as_deref(),
            );
            return;
        }
        let id = dim.id();
        let back = self.dim;
        if dim != back
            && let Err(e) = self.enter_level(dim)
        {
            log::error!("could not open {}: {e}", dim.id());
            return;
        }
        if self.dim == dim {
            if self.world.chunks.contains_key(&chunk) {
                let uuid = entity_nbt::uuid(&tag);
                if self.spawn_saved_ender_pearl(owner, chunk, tag, id) {
                    self.tickets.add_ender_pearl(chunk);
                }
                self.pearl_left_file(owner, conn, uuid);
            } else {
                self.tickets.add_ender_pearl(chunk);
                if let Some(host) = self.lan.as_mut() {
                    host.ender_pearls.push(WaitingPearl {
                        owner,
                        conn,
                        dim,
                        chunk,
                        tag,
                    });
                }
            }
        }
        if self.dim != back
            && let Err(e) = self.enter_level(back)
        {
            log::error!("could not reopen {}: {e}", back.id());
        }
    }

    /// The connection of the player in this game who threw the pearl `p`, by their UUID. The pearl may have no link
    /// to them (it joined from a chunk or a file before they joined this game: a login after the chunk loaded, a
    /// hand-off into this region) or one to the connection they had before they logged in again.
    pub(in crate::game) fn pearl_thrower_here(&self, p: &Projectile) -> Option<u32> {
        if !matches!(p.kind, ProjectileKind::EnderPearl) {
            return None;
        }
        let owner = p.owner_uuid?;
        self.lan
            .as_ref()?
            .hub
            .guests
            .iter()
            .find(|g| g.placed && playerdata::uuid_ints(g.uuid) == owner)
            .map(|g| g.conn)
    }

    /// The waiting pearls of the level in place whose chunk has loaded join it,
    /// after the chunk's own entities.
    pub(super) fn land_waiting_ender_pearls(&mut self) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        if host.ender_pearls.is_empty() {
            return;
        }
        let (dim, chunks) = (self.dim, &self.world.chunks);
        let (ready, waiting) = std::mem::take(&mut host.ender_pearls)
            .into_iter()
            .partition::<Vec<_>, _>(|w| w.dim == dim && chunks.contains_key(&w.chunk));
        host.ender_pearls = waiting;
        // A pearl whose chunk went to another game (its region split) waits there.
        let me = self.regions.link.as_ref().map_or(SERVER, |l| l.id);
        let (kept, moved) = std::mem::take(&mut host.ender_pearls)
            .into_iter()
            .partition::<Vec<_>, _>(|w| self.regions.tasks.owner(w.dim, w.chunk) == me);
        if let Some(host) = self.lan.as_mut() {
            host.ender_pearls = kept;
        }
        for w in moved {
            let owns = self.regions.tasks.owner(w.dim, w.chunk);
            self.regions.tasks.region(
                owns,
                move |g| g.wait_for_ender_pearl(w),
                self.regions.abandoned.as_deref(),
            );
        }
        for w in ready {
            let uuid = entity_nbt::uuid(&w.tag);
            self.spawn_saved_ender_pearl(w.owner, w.chunk, w.tag, dim.id());
            self.pearl_left_file(w.owner, w.conn, uuid);
        }
    }

    /// The waiting pearls `w`'s host shell holds, taken back into this game: each joins the game
    /// that owns its chunk ([`Self::place_ender_pearl`]), with its ticket, instead of riding the
    /// shell into the spares (or being forgotten with a watchdog-killed game). `w` keeps none.
    pub(super) fn take_waiting_pearls_back(&mut self, w: &mut Game<'_>) {
        let Some(host) = w.lan.as_mut() else {
            return;
        };
        let waiting = std::mem::take(&mut host.ender_pearls);
        for pearl in waiting {
            self.place_ender_pearl(pearl.owner, pearl.conn, pearl.dim, pearl.tag);
        }
    }

    /// A pearl another game waited with, handed over: it waits here for its chunk, with its ticket.
    fn wait_for_ender_pearl(&mut self, pearl: WaitingPearl) {
        self.tickets.add_ender_pearl(pearl.chunk);
        if let Some(host) = self.lan.as_mut() {
            host.ender_pearls.push(pearl);
        }
    }

    /// `ServerLevel.addWithUUID` of a pearl from a player's file: a UUID the level
    /// already has refuses it. Whether it joined.
    fn spawn_saved_ender_pearl(
        &mut self,
        owner: [i32; 4],
        chunk: (i32, i32),
        mut tag: Tag,
        level: &str,
    ) -> bool {
        if entity_nbt::uuid(&tag).is_some_and(|uuid| self.target_with_uuid(uuid).is_some()) {
            log::warn!("Failed to spawn player ender pearl in level ({level}), skipping");
            return false;
        }
        // A saved pearl with no owner link (its file held none): the player whose file it came
        // from is its thrower, so it teleports them when it lands, as `loadAndSpawnEnderPearl`'s
        // pearl does for the player it is loaded for.
        if entity_nbt::owner_uuid(&tag).is_none()
            && let Tag::Compound(map) = &mut tag
        {
            map.insert("Owner".into(), Tag::IntArray(owner.to_vec()));
        }
        self.world.queue_entity_nbt(chunk, vec![tag]);
        self.spawn_loaded_entities();
        true
    }
}
