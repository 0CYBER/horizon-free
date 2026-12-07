//! A player's thrown ender pearls go with them (`ServerPlayer.enderPearls`): when they
//! leave, the pearls are saved in their file and leave the world
//! (`PlayerList.remove`, `ServerPlayer.saveEnderPearls`); at login they are spawned
//! again, each with an `ENDER_PEARL` ticket on its chunk
//! (`ServerPlayer.loadAndSpawnEnderPearls`). So a stasis chamber's pearl stays out of
//! reach while its owner is away, and it is still there when they come back.
use super::{Dim, Game};
use horizon_client::{
    entity_nbt,
    lan::{guest::Guest, playerdata},
    projectiles::{Projectile, ProjectileKind},
};
use horizon_core::nbt::Tag;
use std::collections::HashSet;

/// `ServerPlayer.saveEnderPearls`' list in the player's file.
const PEARLS: &str = "ender_pearls";
/// The level each saved pearl was in (`Level.RESOURCE_KEY_CODEC`).
const DIMENSION: &str = "ender_pearl_dimension";

/// A pearl from a player's file that waits for its chunk to load: it joins its
/// level then, as an entity added to a section that is not loaded yet only
/// ticks once its chunk is. Its `ENDER_PEARL` ticket loads the chunk.
pub(super) struct WaitingPearl {
    owner: [i32; 4],
    dim: Dim,
    chunk: (i32, i32),
    tag: Tag,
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
        let owner = playerdata::uuid_ints(guest.uuid);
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
            self.remove_projectile(id);
        }
        saved
    }

    /// `ServerPlayer.loadAndSpawnEnderPearls`, after `placeNewPlayer`
    /// (`PrepareSpawnTask.Ready.spawn`): each pearl the player's file holds joins
    /// the level it names (`loadAndSpawnEnderPearl`). The list leaves the file:
    /// the pearls are in the world again, and the next save writes them anew.
    pub(super) fn load_and_spawn_ender_pearls(&mut self, conn: u32) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let Some(Some((owner, pearls))) = host.hub.update_guest(conn, |g| {
            if !g.placed {
                return None;
            }
            let Some(Tag::Compound(file)) = &mut g.saved else {
                return None;
            };
            let pearls = file.remove(&PEARLS.into())?;
            Some((playerdata::uuid_ints(g.uuid), pearls))
        }) else {
            return;
        };
        // `childrenListOrEmpty`: anything but a list holds no pearls.
        let Tag::List(pearls) = pearls else {
            return;
        };
        for pearl in pearls {
            self.load_and_spawn_ender_pearl(owner, pearl);
        }
    }

    /// `ServerPlayer.loadAndSpawnEnderPearl`: the pearl loads into the level its
    /// `ender_pearl_dimension` names (`EntityType.loadEntityRecursive`, then
    /// `addWithUUID`), and `placeEnderPearlTicket` puts an `ENDER_PEARL` ticket of
    /// radius 2 on its chunk, so the chunk loads and ticks wherever it is. A pearl
    /// whose chunk is not loaded yet waits for it ([`WaitingPearl`]).
    fn load_and_spawn_ender_pearl(&mut self, owner: [i32; 4], mut tag: Tag) {
        // `read(ender_pearl_dimension)` empty: nothing loads, and nothing is said.
        let Some(Tag::String(id)) = tag.get(DIMENSION) else {
            return;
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
            return;
        }
        let Some(at) = entity_nbt::position(&tag) else {
            log::warn!("Failed to spawn player ender pearl in level ({id}), skipping");
            return;
        };
        let dim = Dim::from_id(&id);
        let back = self.dim;
        if dim != back
            && let Err(e) = self.enter_level(dim)
        {
            log::error!("could not open {}: {e}", dim.id());
            return;
        }
        if self.dim == dim {
            let chunk = Self::chunk_of(at);
            if self.world.chunks.contains_key(&chunk) {
                if self.spawn_saved_ender_pearl(chunk, tag, &id) {
                    self.tickets.add_ender_pearl(chunk);
                }
            } else {
                self.tickets.add_ender_pearl(chunk);
                if let Some(host) = self.lan.as_mut() {
                    host.ender_pearls.push(WaitingPearl {
                        owner,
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
        for w in ready {
            self.spawn_saved_ender_pearl(w.chunk, w.tag, dim.id());
        }
    }

    /// `ServerLevel.addWithUUID` of a pearl from a player's file: a UUID the level
    /// already has refuses it. Whether it joined.
    fn spawn_saved_ender_pearl(&mut self, chunk: (i32, i32), tag: Tag, level: &str) -> bool {
        if entity_nbt::uuid(&tag).is_some_and(|uuid| self.target_with_uuid(uuid).is_some()) {
            log::warn!("Failed to spawn player ender pearl in level ({level}), skipping");
            return false;
        }
        self.world.queue_entity_nbt(chunk, vec![tag]);
        self.spawn_loaded_entities();
        true
    }
}
