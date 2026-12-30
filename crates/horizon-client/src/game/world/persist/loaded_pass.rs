//! Save visibility while authoritative rows are lent out.
use super::*;
use horizon_items::saved_items::drop_undecodable;

// A fresh summon also passes through the recursive entity loader. World
// saves remain world saves when the optional provenance feature is off.
#[derive(Clone, Copy, PartialEq, Eq)]
enum EntitySource {
    Fresh,
    Saved,
    SavedWithProvenance,
}

thread_local! {
    static ENTITY_SOURCE: std::cell::Cell<EntitySource> = const { std::cell::Cell::new(EntitySource::Saved) };
}

pub(super) fn restore_disk_entities<R>(active: bool, restore: impl FnOnce() -> R) -> R {
    let source = if active {
        EntitySource::SavedWithProvenance
    } else {
        EntitySource::Saved
    };
    with_entity_source(source, restore)
}

fn restore_entities<R>(from_disk: bool, provenance: bool, restore: impl FnOnce() -> R) -> R {
    if from_disk {
        restore_disk_entities(provenance, restore)
    } else {
        with_entity_source(EntitySource::Fresh, restore)
    }
}

fn with_entity_source<R>(source: EntitySource, restore: impl FnOnce() -> R) -> R {
    if source == ENTITY_SOURCE.get() {
        return restore();
    }
    struct Reset<'a>(&'a std::cell::Cell<EntitySource>, EntitySource);
    impl Drop for Reset<'_> {
        fn drop(&mut self) {
            self.0.set(self.1);
        }
    }
    ENTITY_SOURCE.with(|cell| {
        let _reset = Reset(cell, cell.replace(source));
        restore()
    })
}

pub(super) fn fresh_entity() -> bool {
    ENTITY_SOURCE.get() == EntitySource::Fresh
}

// Only individual NBT decoders use the codec scope. Mod callbacks and
// packet serializers run outside it.
pub(super) fn decode_disk_entity<R>(decode: impl FnOnce() -> R) -> R {
    horizon_client::lan::provenance::maybe_disk_codec(
        ENTITY_SOURCE.get() == EntitySource::SavedWithProvenance,
        decode,
    )
}

pub(super) struct VehicleRestore<'a> {
    pub(super) batch: usize,
    pub(super) player: u128,
    pub(super) imported: &'a [horizon_core::provenance::Held],
}

impl Game<'_> {
    /// The compound retained by Entity.load or the last command edit.
    /// Falling blocks and ominous spawners keep it on the object itself.
    pub(in crate::game) fn custom_data_source(&self, id: u32) -> Option<&Tag> {
        self.persist
            .raw
            .get(&id)
            .or_else(|| {
                self.falling
                    .iter()
                    .find(|f| f.id == id)?
                    .saved
                    .as_deref()
                    .map(|(_, raw)| raw)
            })
            .or_else(|| {
                self.ominous_spawners
                    .iter()
                    .find(|s| s.id == id)?
                    .raw
                    .as_deref()
            })
    }

    pub(super) fn attach_anonymous_data(
        &mut self,
        id: u32,
        payload: Option<horizon_core::nbt::SavedTag>,
    ) {
        if let Some(payload) = payload
            && self.custom_data_source(id).and_then(|tag| tag.get("data")) == Some(payload.value())
        {
            self.persist.custom.insert(id, Arc::new(payload));
        }
    }

    /// Spawn the entities of chunks that finished loading.
    pub(in crate::game) fn spawn_loaded_entities(&mut self) {
        self.spawn_loaded_entities_with_restore(None);
    }

    pub(super) fn spawn_loaded_entities_with_restore(
        &mut self,
        restore: Option<VehicleRestore<'_>>,
    ) {
        let _save_lease = horizon_client::join_seq::visibility::PassLease::enter();
        let loaded = std::mem::take(&mut self.world.loaded_entities);
        let arrivals = self.take_joining_arrivals();
        let provenance = self
            .lan
            .as_ref()
            .is_some_and(|host| host.hub.provenance_on());
        let restored = restore.as_ref().map(|r| r.batch);
        let mut from_disk = HashSet::new();
        for (batch, (key, tags)) in loaded.into_iter().enumerate() {
            let count = tags.len();
            // What a player's file or the game itself brings is in no record yet.
            let mut stored = Some(batch) != restored;
            for pending in tags {
                let (mut tag, reason, mut data) = pending.into_ordered_parts();
                let before = self.next_entity;
                let prior =
                    (!data.is_empty()).then(|| self.persist.unknown.get(&key).map_or(0, Vec::len));
                let fresh = is_fresh(&tag);
                stored &= !fresh;
                if !fresh && reason == horizon_client::world::EntityLoadReason::Ordinary {
                    repair_legacy_villager_pickup(&mut tag);
                }
                // Anonymous source owners have to follow the recursive loader.
                // UUID-bearing owners can still be matched after admission.
                let anonymous = if data.has_anonymous() {
                    data.clone()
                } else {
                    Default::default()
                };
                self.spawn_loaded_entity_inner(key, tag, None, reason, provenance, anonymous);
                if let Some(prior) = prior {
                    // A record retained verbatim bypasses Entity.load. Keep
                    // its original payload without applying the codec copies.
                    if let Some(trees) = self.persist.unknown.get(&key)
                        && trees.len() > prior
                    {
                        let kept = data.subset(&trees[prior..]);
                        if !kept.is_empty() {
                            self.persist
                                .unknown_custom
                                .entry(key)
                                .or_default()
                                .extend(&kept);
                        }
                    }
                    // Never attach incoming data to a resident whose duplicate
                    // was refused or to a differently decoded value.
                    for id in (before + 1)..=self.next_entity {
                        if let Some(uuid) = self.persist.uuid_of(id)
                            && let Some(value) =
                                self.custom_data_source(id).and_then(|tag| tag.get("data"))
                            && let Some(data) = data.take_loaded(Some(uuid), value)
                        {
                            self.persist.custom.insert(id, std::sync::Arc::new(data));
                        }
                    }
                }
            }
            if provenance
                && let Some(census) = self.collect_entity_provenance(&HashSet::from([key]))
            {
                if let Some(restore) = &restore
                    && restore.batch == batch
                    && let Some(host) = self.lan.as_ref()
                    && let Some(ledger) = host.hub.provenance_host()
                {
                    let (player, imported) = (restore.player, restore.imported);
                    for (place, held) in &census {
                        ledger.census_vehicle_restore(
                            host.hub.ticks,
                            *place,
                            held,
                            player,
                            imported,
                        );
                    }
                } else {
                    self.publish_provenance_census(horizon_core::provenance::Pass::Load, &census);
                }
            }
            self.native_entities_load(self.dim.id(), [key.0, key.1], count);
            if stored {
                from_disk.insert(key);
            }
        }
        self.note_entities_stored(&from_disk);
        for arrival in arrivals {
            self.arrival_landed(arrival);
        }
    }

    /// Install one fixture record or explicitly owned live transfer through the same
    /// metadata and join boundary. The transfer token belongs only to this call.
    #[cfg(test)]
    pub(in crate::game) fn spawn_loaded_entity(
        &mut self,
        key: ChunkKey,
        tag: Tag,
        transferred: Option<crate::game::entity_initialization::TransferredEntityState>,
    ) {
        self.spawn_loaded_entity_reason(
            key,
            tag,
            transferred,
            horizon_client::world::EntityLoadReason::Ordinary,
        );
    }

    pub(in crate::game) fn spawn_loaded_entity_reason(
        &mut self,
        key: ChunkKey,
        tag: Tag,
        transferred: Option<crate::game::entity_initialization::TransferredEntityState>,
        reason: horizon_client::world::EntityLoadReason,
    ) {
        self.spawn_loaded_entity_inner(key, tag, transferred, reason, false, Default::default());
    }

    fn spawn_loaded_entity_inner(
        &mut self,
        key: ChunkKey,
        mut tag: Tag,
        transferred: Option<crate::game::entity_initialization::TransferredEntityState>,
        reason: horizon_client::world::EntityLoadReason,
        disk_provenance: bool,
        mut data: entity_nbt::EntityData,
    ) {
        let player_uuid = self.level.player_uuid;
        // A world older builds named by the offline profile names the player that
        // way in its entities too: migrate them as they load, so the next save of
        // the chunk keeps the account's UUID (`playerdata::migrate_owner`).
        if let Some((old, new)) = self.owner_migration {
            entity_nbt::migrate_player_uuid(
                &mut tag,
                horizon_client::lan::playerdata::uuid_ints(old),
                horizon_client::lan::playerdata::uuid_ints(new),
            );
        }
        // PersistentEntitySectionManager.addEntity's `loaded`.
        let from_disk = !take_fresh(&mut tag);
        // An End gateway's traveller never left the level: nothing joins.
        let moved = take_moved(&mut tag);
        // Whatever was added since the last tick joins before this one.
        self.native_joins_flush(false, 0);
        let kind = entity_nbt::kind(&tag).unwrap_or_default();
        // `EntityType.by` finds no type for a player or a kind outside the registry: nothing
        // loads. A mod's kind (another namespace) is the missing-mod gate's to decide.
        self.load_entity_types();
        if transferred.is_none()
            && (kind == "minecraft:player"
                || (self.entity_types_loaded()
                    && !super::super::general::quarantined_kind(&kind)
                    && !self.entity_type_exists(&kind)))
        {
            return;
        }
        let is_mob = self.res.mob_types().contains_key(kind.as_str());
        if transferred.is_none()
            && from_disk
            && is_mob
            && entity_nbt::position(&tag).is_none()
            && !self.world.chunks.contains_key(&(0, 0))
        {
            // The decoder defaults Pos to zero, but that destination has
            // not been read. Keep the source record rather than admitting
            // an entity no resident chunk can save (or overwriting origin).
            // Admission is irreversible: a duplicate is rejected now,
            // not retried after its current owner has left the level.
            let duplicate = entity_nbt::uuid(&tag).is_some_and(|uuid| {
                self.restored_vehicle(uuid).is_some() || self.target_with_uuid(uuid).is_some()
            });
            if !duplicate {
                self.persist.unknown.entry(key).or_default().push(tag);
            }
            return;
        }
        if !super::super::general::quarantined_kind(&kind) {
            drop_unleashable_leash(&mut tag, &kind, is_mob);
        }
        let uuid = entity_nbt::uuid(&tag);
        // This shortcut deduplicates disk copies, never explicit runtime ownership.
        if transferred.is_none() && uuid.is_some_and(|u| self.restored_vehicle(u).is_some()) {
            return;
        }
        // A replayed disk record must not become a second resident. At save time
        // UUID repair would give the extra copy a new identity and keep both.
        // Live portal transfers carry their own ownership and passenger state.
        // What rides the copy may not be one: it is looked at on its own, and gets
        // off, as a rider of a vehicle that is not in the level is never saved. A
        // mod's record is admitted whole, so whoever is live is taken out first.
        let whole = super::super::general::quarantined_kind(&kind)
            || super::super::general::general_type_catalog()
                .slot(&kind)
                .is_some();
        if from_disk
            && !moved
            && transferred.is_none()
            && !whole
            && self.uuid_admission_refused(uuid)
        {
            log::warn!("ignoring a repeated saved {kind} in chunk {key:?} with a live UUID");
            if let Some(Tag::List(riders)) = self.take_unmodeled_passengers(&mut tag, false) {
                let mut cursor = 0;
                for rider in riders {
                    let child = data.for_pending(&rider, &mut cursor);
                    self.spawn_loaded_entity_inner(
                        key,
                        rider,
                        None,
                        reason,
                        disk_provenance,
                        child,
                    );
                }
            }
            return;
        }
        if from_disk
            && !moved
            && transferred.is_none()
            && let Some(rest) = self.rest_of_general_tree(&tag, &mut data)
        {
            log::warn!(
                "loading the saved {kind} in chunk {key:?} without those of it that are live"
            );
            let mut cursor = 0;
            for tree in rest {
                let child = data.for_pending(&tree, &mut cursor);
                self.spawn_loaded_entity_inner(key, tree, None, reason, disk_provenance, child);
            }
            return;
        }
        // As the entity loads: a record kept instead keeps its items as saved.
        if is_mob || entity_nbt::position(&tag).is_some() {
            drop_undecodable(&mut tag, &self.items().component_registry);
        }
        if (matches!(
            kind.as_str(),
            "minecraft:experience_orb"
                | "minecraft:arrow"
                | "minecraft:spectral_arrow"
                | "minecraft:llama_spit"
                | "minecraft:shulker_bullet"
                | "minecraft:experience_bottle"
                | "minecraft:fireball"
                | "minecraft:small_fireball"
                | "minecraft:dragon_fireball"
                | "minecraft:wind_charge"
                | "minecraft:breeze_wind_charge"
                | "minecraft:wither_skull"
                | "minecraft:snowball"
                | "minecraft:ice_ball"
                | "minecraft:egg"
                | "minecraft:ender_pearl"
                | "minecraft:splash_potion"
                | "minecraft:lingering_potion"
                | "minecraft:falling_block"
                | "minecraft:firework_rocket"
                | "minecraft:trident"
                | "minecraft:end_crystal"
                | "minecraft:ender_dragon"
        ) || horizon_client::projectiles::thrown_type(&kind).is_some())
            && let Some(at) = entity_nbt::position(&tag)
        {
            let key = anon_key(&kind, at);
            // `Entity.load` reads `Tags` into the entity's set, and this copy is
            // what `save_*` overlays, so it holds the adopted set too.
            let mut kept = tag.clone();
            Self::normalize_loaded_tags(&mut kept);
            let was = self.persist.anon.insert(key.clone(), (at, kept));
            self.journal_anon((key, was));
        }
        let payload = data.take_anonymous(&tag);
        // Keep anonymous riders paired with their source slots, even for
        // vehicles which normally run the passenger loader themselves.
        let passengers = (transferred.is_none() && !super::super::general::quarantined_kind(&kind))
            .then(|| {
                let own_loader = is_mob
                    || super::super::boats::any_boat_wood(&kind).is_some()
                    || super::super::minecarts::CartKind::from_id(&kind).is_some()
                    || kind == "minecraft:tnt";
                self.take_unmodeled_passengers(&mut tag, own_loader && !data.has_anonymous())
            })
            .flatten();
        let before = self.next_entity;
        // Kinds outside `entity_lists!` first, then the listed kinds
        // (`Entity::load_nbt`), then whatever else is a compound.
        let transferring = transferred.is_some();
        let unloaded = if kind == "minecraft:tnt"
            && !is_mob
            && reason == horizon_client::world::EntityLoadReason::TeleportedTnt
        {
            self.load_tnt_with_portal(tag, uuid, transferred, true);
            Ok(())
        } else if let Some(state) = transferred {
            self.load_listed_transferred(&kind, uuid, player_uuid, tag, state)
        } else {
            restore_entities(from_disk, disk_provenance, || {
                self.load_unlisted(key, &kind, uuid, tag)
                    .or_else(|tag| self.load_listed(&kind, uuid, player_uuid, tag))
            })
        };
        if let Err(tag) = unloaded {
            if transferring {
                log::warn!("refusing unsupported transferred entity kind {kind}");
                return;
            }
            if !kind.is_empty() && entity_nbt::position(&tag).is_some() {
                // A record no listed family claimed: the missing-mod gate
                // decides whether the unknown-kind path may keep it.
                let at = entity_nbt::position(&tag).unwrap();
                if self.general_quarantine_admits(&tag, &kind, at) {
                    self.load_other(tag, &kind);
                }
            } else {
                self.persist.unknown.entry(key).or_default().push(tag);
            }
        }
        if self.next_entity > before {
            self.attach_anonymous_data(before + 1, payload);
        }
        if let Some(passengers) = passengers
            && let Some(id) = ((before + 1)..=self.next_entity).find(|id| {
                self.level_entity(*id as i32).is_some() || self.persist.off_level.contains_key(id)
            })
        {
            restore_entities(from_disk, disk_provenance, || {
                self.load_ordered_passengers(id, passengers, data)
            });
        }
        // PersistentEntitySectionManager.addEntity: every kind that
        // just joined tells the mods; a moved one does not join.
        if moved {
            self.native_joins_skip();
        } else {
            self.native_joins_flush(from_disk, 0);
        }
    }
}

impl EntityMemory {
    /// Puts back the raw record `kept` holds, or takes out the one a spawn added where none was:
    /// the abort of a transaction whose spawn wrote over it (`journal_anon`).
    pub(in crate::game) fn put_back_anon(
        &mut self,
        (key, was): ((String, [u64; 3]), Option<(Vec3, Tag)>),
    ) {
        match was {
            Some(record) => self.anon.insert(key, record),
            None => self.anon.remove(&key),
        };
    }
}
