// Guest save/disconnect passes, ridden vehicle preservation/restoration, and player records.

impl Game<'_> {
    /// `PlayerList.removeAll`: every guest leaves in turn, the vehicle it
    /// alone rides with it (`PlayerList.remove`), and is saved. A panic for one guest does not
    /// stop the others: it goes on once every guest is through, and the guest it hit is back
    /// in the hub. Every place here that catches a panic settles the players it displaced
    /// (`settle_interrupted_players`) before the next player is touched, so none is saved from
    /// another's state. In a server's stop, a player whose file the stop wrote is not saved
    /// again, and a file that could not be written is tried once more.
    pub(super) fn save_leaving_guests(&mut self) {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        let mut panic = None;
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        // Every open menu closes first, in its guest's level
        // (`ServerPlayer.disconnect` -> `doCloseContainer`), so the cursor,
        // the trade and the inputs are back in the file that is saved. A dead
        // guest's drop where it died instead (`lan_place_back`): vanilla's
        // `dropOrPlaceInInventory` drops for every player who has disconnected.
        // They land in the level, which is saved after the players.
        let back = self.dim;
        let open: Vec<(u32, super::Dim)> = host
            .hub
            .guests
            .iter()
            .filter(|g| g.placed && g.participates_in_player_simulation())
            .map(|g| (g.conn, super::Dim::from_name(g.dimension)))
            .collect();
        for (conn, dim) in open {
            let placed = |game: &Self| {
                let host = game.lan.as_ref();
                host.and_then(|host| host.hub.guest(conn))
                    .is_some_and(|g| g.placed)
            };
            if !placed(self) {
                continue;
            }
            let closed = catch_unwind(AssertUnwindSafe(|| {
                if self.enter_level(dim).is_ok() {
                    self.guest_close_all(conn);
                    // The inventory menu's own 2x2 grid too (`InventoryMenu.removed`):
                    // `guest_close_all` closes the open container only, and the grid is
                    // not in the player file, so it goes back before the save.
                    self.lan_crafting_closed(conn, Some(0));
                }
            }));
            if let Err(payload) = closed {
                self.settle_interrupted_players();
                panic = panic.or(Some(payload));
            }
        }
        if let Err(e) = self.enter_level(back) {
            log::error!("could not reopen {}: {e}", back.id());
        }
        // These are shutdown saves, not individual HostEvent::Left disconnects.
        // Do not advance player inventories past a failed world save on shutdown.
        if self.save.storage_failure().is_none() {
            self.save_leaving_pass(false, &mut panic);
        }
        if self.save.storage_failure().is_none() {
            self.save_leaving_pass(true, &mut panic);
        }
        if let Some(host) = self.lan.as_ref() {
            for guest in host.hub.guests.iter() {
                if matches!(self.stop_save(guest.uuid), StopSave::Failed { .. }) {
                    log::error!("Could not save the player file of {}", guest.name);
                }
            }
        }
        if let Some(payload) = panic {
            std::panic::resume_unwind(payload);
        }
    }

    /// One pass of `save_leaving_guests` over the guests: every one the stop has not tried to
    /// save, or with `retry`, those whose file could not be written and was not tried again yet:
    /// a stop tries each player's write at most twice, its fallback included.
    fn save_leaving_pass(
        &mut self,
        retry: bool,
        panic: &mut Option<Box<dyn std::any::Any + Send>>,
    ) {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        let count = self.lan.as_ref().map_or(0, |host| host.hub.guests.len());
        for i in 0..count {
            if self.save.storage_failure().is_some() {
                break;
            }
            let Some(guest) = (self.lan.as_ref()).and_then(|host| host.hub.guests.get(i)) else {
                break;
            };
            let (uuid, simulated) = (guest.uuid, guest.participates_in_player_simulation());
            if !simulated || !self.stop_save(uuid).needs_write(retry) {
                continue;
            }
            let Some(host) = self.lan.as_mut() else {
                break;
            };
            let _logout = host.hub.hold_player_logout(uuid);
            let mut g = host.hub.guests.take_for_save(i);
            let saved = catch_unwind(AssertUnwindSafe(|| {
                // PlayerList.remove: their ender pearls go into their file and leave the world,
                // once a stop: a retry or the fallback writes the ones taken, which are no longer
                // in the world for another take to find.
                if self.stop_ledger().needs_pearls(uuid) {
                    self.take_ender_pearls(&mut g);
                    self.stop_ledger().record_pearls(uuid);
                }
                crate::game::dedicated::crash_fixture("pearls_taken", || true);
                self.take_parent_vehicle(&mut g);
                self.save_guest(&mut g);
            }));
            let lost = match self.lan.as_mut() {
                Some(host) => {
                    host.hub.guests.insert(i, g);
                    false
                }
                None => true,
            };
            if let Err(payload) = saved {
                // Before the next guest: a save callback may have entered another player's turn.
                self.settle_interrupted_players();
                panic.get_or_insert(payload);
            }
            if lost {
                break;
            }
        }
    }

    /// Where player `uuid` is in the server's stop: unsaved outside one.
    pub(super) fn stop_save(&self, uuid: u128) -> StopSave {
        (self.stop_players.as_ref())
            .and_then(|players| players.get(&uuid).copied())
            .unwrap_or(StopSave::Unsaved)
    }

    /// The vehicles the other players in level `dim` ride, all but the
    /// guest `but` (`Entity.hasExactlyOnePlayerPassenger`); `host` adds the
    /// host's own player, in the level in place.
    pub(super) fn ridden_by_others(
        &self,
        guests: &[horizon_client::lan::guest::Guest],
        dim: &str,
        but: Option<u128>,
        host: bool,
    ) -> Vec<u32> {
        let mut others: Vec<u32> = guests
            .iter()
            .filter(|g| g.placed && g.dimension == dim && Some(g.uuid) != but)
            .filter_map(|g| g.vehicle)
            .collect();
        if host && super::Dim::from_id(dim) == self.dim {
            others.extend(self.riding);
        }
        others
    }
    /// `ServerPlayer.saveParentVehicle` of a player riding `vehicle` in level
    /// `dim`, put in place for it if need be; with `remove`, the vehicle tree
    /// leaves the world with the player (`PlayerList.remove`).
    fn parent_vehicle_in(
        &mut self,
        dim: &str,
        vehicle: Option<u32>,
        others: &[u32],
        remove: bool,
    ) -> Option<(horizon_core::nbt::Tag, [i32; 4])> {
        vehicle?;
        let back = self.dim;
        let theirs = super::Dim::from_id(dim);
        if theirs != back
            && let Err(e) = self.enter_level(theirs)
        {
            log::error!("could not open {}: {e}", theirs.id());
            return None;
        }
        let found = if self.dim == theirs {
            let active = remove
                && self
                    .lan
                    .as_ref()
                    .is_some_and(|host| host.hub.provenance_on());
            horizon_client::lan::provenance::maybe_disk_codec(active, || {
                self.parent_vehicle_tag(vehicle, others)
            })
        } else {
            None
        };
        if remove && let Some((_, root, _)) = &found {
            self.remove_vehicle_tree(*root);
        }
        if self.dim != back
            && let Err(e) = self.enter_level(back)
        {
            log::error!("could not reopen {}: {e}", back.id());
        }
        found.map(|(tag, _, attach)| (tag, attach))
    }

    /// `ServerPlayer.loadAndSpawnParentVehicle`: a guest whose file names the
    /// vehicle it rode rides it again, once the vehicle is in the world.
    ///
    /// A vehicle that has not come by `ARRIVAL_STUCK_TICKS` of the rider's waiting for it is not coming
    /// (destroyed, unloaded or lost on the way): the guest forgets it, and its file with it, so that a relog
    /// does not seat the rider on a vehicle that is gone.
    fn restore_guest_vehicles(&mut self) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let ready = |g: &horizon_client::lan::guest::Guest| {
            let chunk = (
                (g.position[0].floor() as i32).div_euclid(16),
                (g.position[2].floor() as i32).div_euclid(16),
            );
            g.placed
                && g.vehicle.is_none()
                && g.dimension == self.dim.id()
                && g.sent_chunks.contains(&chunk)
                // A rider whose trip through a portal is still finding its exit rides on arriving.
                && !self.on_server_trip(g.conn)
        };
        let waiting: Vec<(usize, [i32; 4])> = host
            .hub
            .guests
            .iter()
            .enumerate()
            .filter_map(|(i, g)| Some((i, g.saved_vehicle?)))
            .filter(|(i, _)| ready(&host.hub.guests[*i]))
            .collect();
        for (i, uuid) in waiting {
            let Some(host) = self.lan.as_ref() else {
                return;
            };
            let guest = &host.hub.guests[i];
            let raw = guest.saved.clone();
            let entity = guest.entity_id as u32;
            let id = match self.restore_saved_vehicle_from(uuid, raw.as_ref(), Some(guest.uuid)) {
                crate::game::persist::SavedVehicle::Restored(id) => id,
                // The spawned tree was discarded for want of its Attach: the
                // guest's saved ride is gone, not pending a respawning retry.
                crate::game::persist::SavedVehicle::Discarded => {
                    let Some(host) = self.lan.as_mut() else {
                        return;
                    };
                    host.hub.guests.update(i, |g| {
                        if let Some(horizon_core::nbt::Tag::Compound(p)) = &mut g.saved {
                            p.remove(&"RootVehicle".into());
                        }
                        g.saved_vehicle = None;
                        g.saved_vehicle_waited = 0;
                    });
                    continue;
                }
                crate::game::persist::SavedVehicle::Retry => {
                    let Some(host) = self.lan.as_mut() else {
                        return;
                    };
                    host.hub.guests.update(i, |g| {
                        g.saved_vehicle_waited += 1;
                        if g.saved_vehicle_waited
                            > crate::game::region_entities::ARRIVAL_STUCK_TICKS
                        {
                            if let Some(horizon_core::nbt::Tag::Compound(p)) = &mut g.saved {
                                p.remove(&"RootVehicle".into());
                            }
                            g.saved_vehicle = None;
                            g.saved_vehicle_waited = 0;
                        }
                    });
                    continue;
                }
            };
            let order = self.boarding_order(id, entity, true);
            let Some(host) = self.lan.as_mut() else {
                return;
            };
            host.hub.guests.update(i, |g| {
                if let Some(horizon_core::nbt::Tag::Compound(p)) = &mut g.saved {
                    p.remove(&"RootVehicle".into());
                }
                g.vehicle = Some(id);
                g.vehicle_order = order;
                g.saved_vehicle = None;
                g.saved_vehicle_waited = 0;
                // Pair the stationary restored entities before their passenger packet.
                g.moved = true;
            });
        }
    }
    /// The file name of a player's advancements and statistics: an
    /// integrated server's owner keeps single player's.
    fn records_uuid(&self, host: &LanHost, uuid: u128) -> Option<[i32; 4]> {
        if host.owner.as_ref().is_some_and(|o| o.uuid == uuid) {
            self.level.player_uuid
        } else {
            Some(playerdata::uuid_ints(uuid))
        }
    }
    /// `PlayerAdvancements.applyFrom`'s warnings at a reload, for each network player but the
    /// one the game acts for, whose progress is the game's own.
    pub(in crate::game) fn warn_guests_unknown_advancements(
        &self,
        tree: &horizon_client::advancements::Tree,
    ) {
        let Some(host) = &self.lan else { return };
        for guest in host.hub.guests.iter() {
            if guest.advancements_loaded
                && self.lan_guest_swaps.last() != Some(&guest.conn)
                && let Some(uuid) = self.records_uuid(host, guest.uuid)
            {
                let path = super::stats::player_json(&self.world_root, "advancements", uuid);
                guest.advancements.warn_unknown(tree, &path);
            }
        }
    }
    /// `PlayerList.saveAll`: statistics belong to each connected player's
    /// live record, independently of the dirty entries sent to their client.
    pub(super) fn save_connected_guest_statistics(
        &self,
        host: &LanHost,
        full: bool,
        already_saved: Option<u128>,
    ) {
        for guest in &host.hub.guests {
            if already_saved == Some(guest.uuid)
                || self.region_abandoned()
                || !guest.placed
                || guest.released
                || !guest.participates_in_player_simulation()
            {
                continue;
            }
            let Some(uuid) = self.records_uuid(host, guest.uuid) else {
                continue;
            };
            if let Some(play) = host.play.get(&guest.conn) {
                play.stats.write_fenced(
                    &super::stats::player_json(&self.world_root, "stats", uuid),
                    self.regions.abandoned.as_deref(),
                    full,
                );
            }
        }
    }

    /// The advancements and statistics files of a held arrival, before it is placed
    /// (`player-confirm`): each through a new file, synced and renamed into place
    /// (`save::write_durable`), so the reply's `ok` means both are on the disk whole.
    pub(super) fn write_arrival_records(
        &self,
        host: &LanHost,
        guest: &horizon_client::lan::guest::Guest,
    ) -> std::result::Result<(), String> {
        if self.adv.tree.list.is_empty() {
            return Ok(());
        }
        let Some(uuid) = self.records_uuid(host, guest.uuid) else {
            return Ok(());
        };
        let write = |dir: &str, json: &serde_json::Value| {
            let path = super::stats::player_json(&self.world_root, dir, uuid);
            super::stats::write_player_json(&path, json)
        };
        write_arrival_progress(
            &self.adv.tree,
            guest,
            host.play.get(&guest.conn).map(|play| &play.stats),
            write,
        )
    }

    /// The integrated server's owner into the world's player, for `Level::write`.
    /// Returns the owner's uuid and name when they were stored. The owner's guest record
    /// holds their live attachments; a save runs outside the owner's turn.
    pub(super) fn store_owner(&mut self, full: bool) -> Option<(u128, String)> {
        let uuid = self.lan.as_ref().and_then(|h| h.owner.as_ref())?.uuid;
        let (riding, dim, others) = self.lan.as_ref().and_then(|h| {
            let g = h.hub.online_players().find(|g| g.uuid == uuid)?;
            let others = self.ridden_by_others(&h.hub.guests, &g.dimension, Some(uuid), true);
            Some((g.vehicle, g.dimension, others))
        })?;
        // The vehicle the owner rides (`ServerPlayer.saveParentVehicle`).
        let vehicle = self
            .parent_vehicle_in(&dim, riding, &others, false)
            .map(|(tag, _)| tag);
        let stored = self.with_lan_lifted(|game, host| {
            let i = (host.hub.guests.iter()).position(|g| g.uuid == uuid && g.placed);
            let Some(i) = i else {
                if let Some(saved) = host.owner.as_ref().and_then(|o| o.saved.as_ref()) {
                    game.level.position = saved.position;
                }
                return None;
            };
            // The record holds the owner's live map; `player_state` has one only within a turn.
            debug_assert!(
                game.lan_acting_uuid != Some(uuid),
                "the owner was saved during their own turn"
            );
            // The warden spawn tracker is saved with the player (#16696).
            let warden = game.warden_tracker_tag();
            host.hub.guests.update(i, |g| {
                let g = playerdata::with_warden(g, warden);
                playerdata::store(g, &mut game.level, vehicle);
            });
            let g = &host.hub.guests[i];
            game.save_guest_records(host, g, full);
            Some(g.name.clone())
        })?;
        stored.map(|name| (uuid, name))
    }
}
