//! Per-region worker tick phases and traveller admission.

use super::*;
use crate::game::region_tasks::Arrival;
use horizon_client::lan::guest::Guest;

/// A player whose teleport was still on its way at the stop is saved where it goes to, as if it had been made at once.
/// An End gateway's, whose exit is only looked for there, is not: they are saved where they went in.
fn put_down(guest: &mut Guest, arrival: Arrival) {
    if arrival.keep_motion {
        return;
    }
    // Into another level a player brings no fall.
    if guest.dimension != arrival.dim.id() {
        if let Some(motion) = guest.motion.as_mut() {
            motion.fall_distance = 0.0;
        }
        if let Some(body) = guest.loaded_body.as_mut() {
            body.fall_distance = 0.0;
        }
    }
    guest.dimension = arrival.dim.id().into();
    guest.position = arrival.position;
    guest.previous_position = arrival.position;
    if let Some([yaw, pitch]) = arrival.rotation {
        (guest.yaw, guest.pitch, guest.head_yaw) = (yaw, pitch.clamp(-90.0, 90.0), yaw);
    }
    // A teleport wakes a sleeper and ends what moved them.
    (guest.bed, guest.sleeping, guest.sleep_timer) = (None, false, 0);
    if let Some(motion) = guest.motion.as_mut() {
        let [x, y, z] = arrival.position;
        motion.position = horizon_core::geometry::Vec3::new(x, y, z);
        motion.velocity = horizon_core::geometry::Vec3::ZERO;
        let _ = motion.set_sleeping(false);
    }
}

impl Game<'_> {
    /// The part of [`Self::tick_region_phases`] in which its entities and blocks tick, from the chunk tickets to
    /// the sleepers: what the server's tick does for a level in `tick_first_level` and `tick_world`.
    pub(super) fn tick_region_level(
        &mut self,
        steps: &mut horizon_client::spans::Laps,
    ) -> Result<()> {
        use crate::game::region_profile::{Phase, lap};
        self.update_chunk_tickets();
        steps.lap("region_tickets");
        self.tier_terrain();
        self.score_destroyed_entities();
        // Prime sculk trackers before any entity moves this tick, so a listener that arrived between ticks
        // baselines start-of-tick state rather than folding this tick's movement into the baseline.
        self.sculk_prime_if_listening();
        // The lingering potions' clouds age, dose and expire with the ground they stand on, before its
        // entities, as in the server's tick (`tick_effects`).
        self.tick_potion_clouds();
        self.postprocess_chunks()?;
        lap(Phase::Stream);
        steps.lap("region_postprocess");
        if self.region_abandoned() {
            return Ok(());
        }
        // The anticheat's timer is given its players' time since their last tick here: a region's hub does not
        // poll the network, where the server's hub does it. Advance `hub.ticks` monotonically on every region
        // tick so ACW steps, velocity/push change stamps, and anticheat pings never repeat a frozen tick ID
        // while the server thread has not paused the region to sync settings.
        if let Some(host) = self.lan.as_mut() {
            host.hub.ticks = host.hub.ticks.saturating_add(1);
            host.hub.anticheat_tick(self.clock.rate());
        }
        // Its players' packets first, before its block ticks, as vanilla.
        self.tick_lan_packets();
        steps.lap("region_packets");
        lap(Phase::Network);
        if self.region_abandoned() {
            return Ok(());
        }
        let sent = self.tick_blocks()?;
        lap(Phase::Blocks);
        steps.lap("region_blocks");
        if self.region_abandoned() {
            return Ok(());
        }
        // What the blocks spawned (a dispensed minecart, a lit TNT, a placed boat) joins before entities tick.
        self.native_joins_flush(false, 0);
        self.lan_mark_synced();
        // Arrivals join before both entity-pass cutoffs, as in `tick_world`.
        self.tick_portal_arrivals();
        self.ticked_entities_through = self.next_entity;
        self.begin_ordered_ticks();
        self.tick_paintings();
        self.tick_item_frames();
        self.tick_explicit_knots();
        self.tick_summoned_eyes();
        self.handle_vehicle_portals();
        self.ordered_before(crate::game::ordered_tick::Batch::ArmorStands)?;
        let late_stands = self.late_armor_stand_joins();
        self.ordered.hold_after_late_stands(&late_stands);
        self.tick_armor_stands_if(|a| !late_stands.contains(&a.join))?;
        self.tick_cushions();
        self.ordered_before(crate::game::ordered_tick::Batch::Boats)?;
        self.tick_ordered_boats()?;
        self.ordered_before(crate::game::ordered_tick::Batch::Carts)?;
        self.tick_ordered_carts()?;
        self.tick_vehicle_watch();
        self.tick_thunder();
        self.tick_lecterns();
        self.tick_bolts();
        self.tick_fishing();
        self.ordered_before(crate::game::ordered_tick::Batch::Tridents)?;
        self.tick_tridents();
        self.ordered_before(crate::game::ordered_tick::Batch::Rockets)?;
        self.tick_rockets();
        self.tick_ominous_item_spawners();
        self.handle_entity_portals();
        self.handle_end_gateway_portals();
        self.items_before_mobs()?;
        self.native_leaves_flush();
        self.native_joins_flush(false, 0);
        self.touch_arrows();
        // The saved and generated entities of the chunks its streamer loaded join the level, as in the server's
        // tick (`tick_world`): without it they waited in the world until the region split or came home.
        self.spawn_loaded_entities();
        // The players' ender pearls whose chunks have loaded here, after the chunks' own entities.
        self.land_waiting_ender_pearls();
        self.ordered_before(crate::game::ordered_tick::Batch::Mobs)?;
        lap(Phase::Entities);
        steps.lap("region_entities");
        if self.region_abandoned() {
            return Ok(());
        }
        self.tick_mobs()?;
        lap(Phase::Mobs);
        steps.lap("region_mobs");
        if self.region_abandoned() {
            return Ok(());
        }
        let late_cut = self.ordered.late_stand_cut();
        let mut late_joins: Vec<_> = late_stands.iter().copied().collect();
        late_joins.sort_unstable();
        let born = self.ordered.born;
        let mut moved_stands = Vec::new();
        for join in late_joins {
            let cut = join.min(self.ordered.general_min());
            self.ordered_before_cut(cut)?;
            let moved = self.tick_armor_stands_if(|a| a.join == join && a.join < born)?;
            moved_stands.extend(moved);
        }
        if !moved_stands.is_empty() {
            self.position_stand_riders(&moved_stands);
        }
        if late_cut < horizon_client::join_seq::JoinSeq::MAX {
            let late_projectile_min = self
                .creatures
                .projectiles
                .iter()
                .filter(|p| p.join >= late_cut)
                .map(|p| p.join)
                .min()
                .unwrap_or(horizon_client::join_seq::JoinSeq::MAX);
            let cut = late_projectile_min.min(self.ordered.general_min());
            self.ordered_before_cut(cut)?;
            self.tick_projectiles_until(late_cut, horizon_client::join_seq::JoinSeq::MAX, false)?;
        }
        self.native_leaves_flush();
        self.recheck_golem_openers();
        self.tick_mod_container_viewers();
        self.ordered_before(crate::game::ordered_tick::Batch::General)?;
        self.tick_general()?;
        self.finish_ordered_ticks()?;
        self.tick_experience();
        self.native_leaves_flush();
        self.find_entity_portals();
        self.resolve_arrivals();
        self.tick_entity_contacts()?;
        self.native_joins_flush(false, 0);
        self.native_leaves_flush();
        // Broadcast block changes from scheduled/random ticks before entity and block-entity writes (#8430).
        if let (Some(sent), Some(log)) = (sent, self.world.block_log.as_mut()) {
            self.world.block_log_held = log.split_off(sent.min(log.len()));
        }
        lap(Phase::Entities);
        steps.lap("region_entities");
        if self.region_abandoned() {
            return Ok(());
        }
        // Its players' turn: their own ticks, entities, chunks and block changes, from its own world.
        self.tick_lan(false);
        let held = std::mem::take(&mut self.world.block_log_held);
        if let Some(log) = self.world.block_log.as_mut() {
            log.extend(held);
        }
        // A player who went through a portal into another level goes to the server thread for the trip.
        self.send_portal_trips();
        steps.lap("region_network");
        lap(Phase::Network);
        if self.region_abandoned() {
            return Ok(());
        }
        // The End's fight when this region holds the island (game/runtime/region_level_data.rs), its crystals,
        // breath and thrown eyes, and End gateway travel/arrivals, after its players as on the server's tick.
        self.tick_end()?;
        self.find_end_gateway_portals();
        self.resolve_end_gateway_arrivals()?;
        self.route_end_gateway_arrivals(None);
        self.keep_gateway_destinations();
        // Primed TNT and falling blocks that joined since the spawn packets (the early pass leaves them
        // out until `announced` passes them), then everything joined counts as announced, as the server's
        // tick does (#10063).
        self.run_ordered_ticks(horizon_client::join_seq::JoinSeq::MAX, true)?;
        self.apply_late_wind_pushes();
        self.tick_late_contacts();
        self.ordered.announced = horizon_client::join_seq::JoinSeq::upcoming();
        lap(Phase::Entities);
        steps.lap("region_entities");
        if self.region_abandoned() {
            return Ok(());
        }
        self.tick_moving_pistons()?;
        self.tick_block_entities()?;
        // Sculk in its own chunks: the vibrations its players and mobs make, and the sensors, shriekers and
        // catalysts that answer them.
        self.tick_sculk_entities();
        self.tick_sculk_blocks()?;
        // The bells' and conduits' server tickers, then hurt teleports (e.g. conduit hurting an enderman).
        self.tick_block_entity_servers();
        self.settle_hurt_teleports()?;
        self.take_vehicle_baselines();
        lap(Phase::BlockEntities);
        steps.lap("region_block_entities");
        if self.region_abandoned() {
            return Ok(());
        }
        self.tick_particles();
        // `entityManager.tick()` after every block entity ticker, as the server's tick ends its level pass
        // (`tick_world`): the chunks its own streamer loaded before this pass have their entities loaded from the
        // next, and block-tick from then on. Without it they stayed pending: no furnace or hopper there ever ticked.
        self.world.entities_pending.clear();
        self.tick_game_tests();
        // Sleep: the night is skipped by the server, which sums what the regions report; a skipped night wakes
        // this region's players too.
        let dim_id = self.dim.id();
        if self
            .lan
            .as_mut()
            .is_some_and(|h| h.hub.take_wake_request(dim_id))
        {
            self.wake_guests();
        }
        self.free_left_beds();
        if let Some(h) = self.lan.as_mut() {
            h.hub.set_away_sleep(dim_id, (0, 0, 0));
        }
        let counts = self.sleep_counts();
        if let Some(h) = self.lan.as_mut() {
            h.hub.set_away_sleep(dim_id, counts);
        }
        lap(Phase::Finish);
        steps.lap("region_sleep");
        Ok(())
    }

    /// The players still in the queues are the server's game's: no region takes them in at the stop.
    pub(super) fn take_in_travellers(&mut self, parked: &mut [(Dim, ResidentSet)]) -> bool {
        let transfers = self.regions.tasks.take_all_transfers();
        let handoffs = self.regions.tasks.take_handoffs(|_| true);
        if !transfers.is_empty() || !handoffs.is_empty() {
            let mut restored_conns = Vec::new();
            if self.lan.is_some() {
                for (_, mut transfer) in transfers {
                    let conn = transfer.kit.guest.conn;
                    put_down(&mut transfer.kit.guest, transfer.arrival);
                    self.give_player_kit(transfer.kit, transfer.arrival.dim);
                    restored_conns.push(conn);
                }
                let mut sent_on = Vec::new();
                for handoff in handoffs {
                    let (conn, at) = (handoff.kit.guest.conn, handoff.arrival);
                    // A portal's trip, like a respawn, has not been made yet: they are where it begins.
                    let sent = handoff.trip.is_none() && !handoff.respawn;
                    let other_level = at.dim != handoff.from;
                    self.give_player_kit(handoff.kit, handoff.from);
                    restored_conns.push(conn);
                    if sent {
                        sent_on.push((conn, at, other_level));
                    }
                }
                for (conn, at, other_level) in sent_on {
                    // A mod may refuse a trip into another level, as it may in a tick.
                    let teleport = crate::game::server_travel::TravelCause::Teleport;
                    if (!other_level || self.server_player_travel_allowed(conn, at.dim, teleport))
                        && let Some(host) = self.lan.as_mut()
                    {
                        let _ = host.hub.update_guest(conn, |guest| put_down(guest, at));
                    }
                }
                if let Some(host) = self.lan.as_mut() {
                    host.hub.release_away_conns(&restored_conns);
                }
            }
            for &conn in &restored_conns {
                for (_, set) in parked.iter_mut() {
                    for slot in &mut set.games {
                        slot.conns.retain(|&c| c != conn);
                    }
                }
                self.forget_away_conn(conn);
            }
            self.bind_lan_residents();
            return true;
        }
        false
    }

    /// What the last ticks queued for a region or for the server's game is run now, with every region parked and before
    /// any of them is written: no tick will come for it. A raid, a pearl or a command on its way would be lost.
    /// A task may queue another one, for a game that has had its turn: a few rounds, as many as such a chain is long.
    /// A command for everybody goes after the players on their way, to where they are taken in.
    pub(super) fn run_tasks_left_at_the_stop(
        &mut self,
        parked: &mut [(Dim, ResidentSet)],
        names: &FxHashMap<u128, String>,
    ) {
        const ROUNDS: usize = 16;
        for _ in 0..ROUNDS {
            let mut ran = self.run_queued_tasks();
            for slot in parked.iter_mut().flat_map(|(_, set)| &mut set.games) {
                if let Some(w) = slot.game.as_deref_mut() {
                    let _scope = w.regions.pass_owner.scope();
                    ran |= w.run_queued_tasks();
                }
            }
            // The rest of their tasks is run where they are now.
            ran |= self.take_in_travellers(parked);
            if !ran {
                break;
            }
        }
        let left = self.regions.tasks.tasks_left();
        if left > 0 {
            log::warn!("regions: {left} tasks were not run before the server stopped");
        }
        // The console may have said that these were done.
        for (uuid, count) in self.regions.tasks.entity_tasks_left() {
            if let Some(name) = names.get(&uuid) {
                log::warn!(
                    "Not carried out, as the server stopped first: {count} commands, teleports or other tasks for {name}"
                );
            }
        }
    }

    /// One region game's phases of the tick: the level's entities and blocks in its chunks, around its players.
    ///
    /// The watchdog may let the region go in the middle of it. It is asked about between the phases, so that a tick
    /// that goes on after a hang does as little as can be: no more of its players' packets, commands or mods' hooks.
    /// What still gets through is refused where it would reach another game or the disk.
    pub(in crate::game) fn tick_region_phases(&mut self) -> Result<()> {
        use crate::game::region_profile::{Phase, detail_lap, lap};
        let mut steps = horizon_client::spans::laps();
        // Keep `change_cause::active()` synced on the worker thread before any tasks, hooks,
        // player packets, or block ticks run (including tick 1).
        Self::sync_block_change_causes();
        // The level's clock, weather, rules and border as the global tick last published them, and the server's
        // scoreboard, boss bars and storage.
        self.read_global();
        self.read_shared_scores();
        // The ops, bans and whitelist, as changed anywhere since its last tick.
        self.reconcile_server_lists();
        steps.lap("region_global");
        // What other regions asked of this one, before the tick's own work.
        self.run_region_tasks();
        steps.lap("region_tasks");
        if self.region_abandoned() {
            return Ok(());
        }
        // Its mobs' targets and leads in other regions, as far as their regions answered.
        self.resolve_far_refs();
        self.level_pass = crate::game::levels::Pass {
            first: false,
            last: false,
            running: Some(true),
            packets_drained: false,
        };
        lap(Phase::Setup);
        steps.lap("region_references");
        // The native mods' tasks for its entities and chunks, then its part of the level's tick hooks: a level's
        // `level_tick_pre` and `level_tick_post` run for the server's part and for each region's, each reading the
        // chunks and entities it holds.
        self.run_native_placed_tasks();
        let level = self.level(self.dim.id());
        if let Some(level) = level {
            self.native_level_tick_pre(level);
        }
        lap(Phase::Hooks);
        steps.lap("region_hooks");
        // A sleeper handed off by a task above (or before this tick) must free
        // their bed before `update_world` can unload and save its chunk.
        self.free_left_beds();
        // Entities added since the last tick join the level before it ticks, and sulfur cubes on this
        // worker thread see this level's `tnt_explodes` game rule.
        self.native_joins_flush(false, 0);
        horizon_client::mobs::sulfur_cube::set_tnt_explodes(
            self.ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::TNT_EXPLODES),
        );
        // Its own chunks: the ones its players' areas need are loaded, generated, lit and unloaded here, on this
        // thread and the shared workers, as the server's tick does for the chunks no region owns.
        self.update_dedicated_streaming();
        // The holds on chunks a command or a mod asked for time out here, as in the server's tick: one that stayed
        // kept its chunk loaded and ticking, and the regions of the players on either side of it one region.
        self.streaming.purge_unknown_tickets();
        self.update_world();
        steps.lap("region_stream");
        self.with_block_contacts(true, |w| w.tick_region_level(&mut steps))?;
        if self.region_abandoned() {
            return Ok(());
        }
        if let Some(level) = level {
            self.native_level_tick_post(level);
        }
        lap(Phase::Hooks);
        steps.lap("region_hooks");
        if self.region_abandoned() {
            return Ok(());
        }
        self.kick_idle_players();
        // Where its players stand now, for the other games: a command's target, a native mod's far players (the
        // server's hub does this at its own tick's end, which a region's pass never is).
        if let Some(h) = self.lan.as_ref() {
            h.hub.publish_places();
            h.hub.encoder.maintain();
        }
        // The light its block changes made is worked out by its own streamer at the start of the next tick
        // (`update_world`), as the server's is for the chunks it holds: small edits at once, a big batch (a
        // `/fill`) by the workers.
        // ServerBossEvent broadcasts to its own players, after its entities have ticked: the custom bars of its copy
        // of the global tick's, its withers', and the raids and the fight it holds.
        self.publish_boss_bars();
        self.lan_note_joined();
        // What its players' commands left for a later tick, as the server's `tick_world` does.
        self.tick_command_extras();
        // What the global tick needs of this region: its living players and its mob counts.
        self.send_census();
        steps.lap("region_publish");
        // What left its ground for another region's this tick goes to that region (region_entities.rs), and
        // what went through a portal to where it lands.
        detail_lap(Phase::Finish);
        self.hand_off_strays(None);
        detail_lap(Phase::Handoff);
        steps.lap("region_handoff");
        self.route_portal_arrivals(None);
        // What its commands and players changed of the scoreboard, the boss bars and the storage.
        self.send_score_changes();
        steps.lap("region_portals_scores");
        // A save the server asked for: the region writes its own chunks, entities and players (region_saves.rs).
        detail_lap(Phase::Finish);
        self.save_region_if_due();
        detail_lap(Phase::Save);
        steps.lap("region_save");
        self.publish_server_debug(self.dim);
        Ok(())
    }
}
