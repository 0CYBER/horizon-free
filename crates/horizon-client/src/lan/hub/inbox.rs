// Included in lan/hub.rs to preserve its existing module scope.
// Serverbound play packet draining, movement validation, anti-fly/solid-entity checks, and block acknowledgements.

/// A packet Horizon sends as raw bytes (no fields worth a type).
/// multiplayer.disconnect.invalid_player_movement.
/// Mth.wrapDegrees.
pub(super) fn wrap_degrees(degrees: f32) -> f32 {
    let mut wrapped = degrees % 360.0;
    if wrapped >= 180.0 {
        wrapped -= 360.0;
    }
    if wrapped < -180.0 {
        wrapped += 360.0;
    }
    wrapped
}

/// The packets of one player handled in a tick; the rest wait for the next.
pub(super) const PACKETS_PER_TICK: usize = 400;

/// Legacy ordinary-packet transport counter, still used by conn::Undrained.
/// Hub retention uses provider byte credit instead; raw input never uses this cap.
pub(crate) const INBOX_LIMIT: usize = 20 * PACKETS_PER_TICK;

/// Legacy ordinary-packet transport wire counter, not a Hub inbox quota.
pub(crate) const INBOX_BYTES: usize = 16 << 20;

/// The `minecraft:gravity` attribute's default, for a guest whose body does not exist yet.
pub(super) const PLAYER_GRAVITY: f64 = 0.08;

/// `ServerGamePacketListenerImpl.noBlocksAround` over a box: every block from `lo` to `hi` is
/// `isAir()` (`air`'s state table), in loaded chunks (a chunk not loaded yet is not known to be air).
pub fn no_blocks_in(world: &World, lo: [f64; 3], hi: [f64; 3], air: &ChunkEncoder) -> bool {
    let cell = |v: f64| v.floor() as i32;
    (cell(lo[0])..=cell(hi[0])).all(|x| {
        (cell(lo[2])..=cell(hi[2])).all(|z| {
            world.loaded(x, z)
                && (cell(lo[1])..=cell(hi[1])).all(|y| air.is_air(world.block(x, y, z).0))
        })
    })
}

/// `ServerGamePacketListenerImpl.getMaximumFlyingTicks`: 80 ticks, more where
/// gravity is weaker, none at all (never kicked) without gravity.
pub(super) fn maximum_flying_ticks(gravity: f64) -> i32 {
    if gravity < f64::from(1.0E-5_f32) {
        return i32::MAX;
    }
    let modifier = 0.08 / gravity;
    // Mth.ceil is (int) with a floor correction; a double past int range
    // saturates like the Java cast.
    (80.0 * modifier.max(1.0)).ceil() as i32
}

pub(super) fn invalid_movement() -> Tag {
    translatable("multiplayer.disconnect.invalid_player_movement", &[])
}

/// `AgeableMob.DATA_BABY_ID` in an entity state's meta (absent: grown up).
pub(super) fn entity_is_baby(e: &EntityState) -> bool {
    e.meta
        .iter()
        .any(|(index, _, v)| *index == 16 && matches!(v, Value::Bool(true)))
}

/// `LivingEntity.isAlive` in an entity state's meta: `DATA_HEALTH_ID` (9) is
/// absent at its default of 1, and a living entity at no health is not alive.
pub(super) fn living_entity_alive(e: &EntityState) -> bool {
    !e.meta
        .iter()
        .any(|(index, _, v)| *index == 9 && matches!(v, Value::Float(h) if *h <= 0.0))
}

/// `HappyGhast.canBeCollidedWith` / `Shulker.canBeCollidedWith` /
/// `AbstractBoat.canBeCollidedWith` — the only three overrides in vanilla 26.3
/// (`Entity.canBeCollidedWith` is false) — as support for feet at `at`: the
/// player's box overlaps the entity's box and its feet rest on the box's top.
///
/// A happy ghast's server-side answer for a player is its still timeout, which
/// `HappyGhast.tick` renews whenever `scanPlayerAboveGhast` sees a
/// non-spectator player in the box above its top; feet resting on the top and
/// overlapping is inside that box, so this player is the one holding it still
/// in vanilla. (Horizons mob tick renews the flag from its one selected
/// player; the hub does not borrow that narrower answer.)
pub(super) fn vanilla_solid_entity_supports_feet(
    e: &EntityState,
    at: [f64; 3],
    player_width: f32,
) -> bool {
    let (half, top_lo, top_hi) = match e.kind.as_str() {
        "minecraft:happy_ghast" => {
            if entity_is_baby(e) || !living_entity_alive(e) {
                return false;
            }
            (2.0, 4.0, 4.0)
        }
        "minecraft:shulker" => {
            if !living_entity_alive(e) {
                return false;
            }
            // The lid's lift as it peeks: the state carries only the peek
            // target, not the eased amount, so the top keeps the range of
            // `solid_entity_supports_feet`.
            (0.5, 1.0, 1.5)
        }
        kind if kind.ends_with("boat") || kind.ends_with("raft") => (0.6875, 0.5625, 0.5625),
        _ => return false,
    };
    let reach = f64::from(player_width) / 2.0 + half;
    (at[0] - e.position[0]).abs() <= reach
        && (at[2] - e.position[2]).abs() <= reach
        && at[1] >= e.position[1] + top_lo - 0.0625
        && at[1] <= e.position[1] + top_hi + 0.0625
}

pub(super) fn solid_entity_supports_feet(e: &EntityState, at: [f64; 3], player_width: f32) -> bool {
    let (half, top_lo, top_hi) = match e.kind.as_str() {
        "minecraft:happy_ghast" => {
            // `HappyGhast.canBeCollidedWith`: a baby happy ghast (a ghastling)
            // or a dead one is never collidable, so lenient floating's wider
            // reach must not spare a player standing where an adult's top
            // would be.
            if entity_is_baby(e) || !living_entity_alive(e) {
                return false;
            }
            (2.0, 4.0, 4.0)
        }
        "minecraft:shulker" => {
            // `Shulker.canBeCollidedWith` is `isAlive()`: a dead shulker is
            // never collidable, even under lenient floating's wider reach.
            if !living_entity_alive(e) {
                return false;
            }
            // A peeking shulker extends up to +0.5 blocks.
            (0.5, 1.0, 1.5)
        }
        kind if kind.ends_with("boat") || kind.ends_with("raft") => (0.6875, 0.5625, 0.5625),
        _ => return false,
    };
    let reach = f64::from(player_width) / 2.0 + half + 0.0625;
    (at[0] - e.position[0]).abs() <= reach
        && (at[2] - e.position[2]).abs() <= reach
        && at[1] >= e.position[1] + top_lo - 0.15
        && at[1] <= e.position[1] + top_hi + 0.55
}

/// Whether a rejected `moved too quickly!` packet is an impossible non-gliding vertical jump
/// (such as a mace vclip) or an extreme teleport spoof (>20 blocks/packet) for `Check::Blatant`.
pub(super) fn blatant_moved_too_quickly(
    d: [f64; 3],
    excess_sq: f64,
    packets: i32,
    fall_flying: bool,
) -> Option<String> {
    if fall_flying {
        return None;
    }
    let pkts = packets.max(1);
    if d[1] >= 8.0 {
        Some(format!(
            "vertical jump exceeded limit (dx {:+.2} dy {:+.2} dz {:+.2}, {pkts} pkt)",
            d[0], d[1], d[2]
        ))
    } else if excess_sq > 400.0 * f64::from(pkts) {
        Some(format!(
            "teleport distance exceeded limit (dx {:+.2} dy {:+.2} dz {:+.2}, {pkts} pkt)",
            d[0], d[1], d[2]
        ))
    } else {
        None
    }
}

impl Hub {
    // ---- incoming ------------------------------------------------------
    /// The squared movement past 1.0E-5F (handlePlayerKnownMovement).
    pub(super) fn moved_far(&self, i: usize, to: [f64; 3]) -> bool {
        let from = self.guests[i].position;
        let d: f64 = (0..3).map(|k| (to[k] - from[k]).powi(2)).sum();
        d > f64::from(1.0E-5_f32)
    }
    /// handlePlayerCommand's START_SPRINTING and STOP_SPRINTING: `setSprinting`, whose movement
    /// speed modifier the attributes then sync to the client (which takes the modifiers as sent:
    /// one without it would slow a sprinting client to a walk).
    pub(super) fn set_sprinting(&mut self, i: usize, sprinting: bool) {
        self.guests.update_nameless(i, |g| {
            g.sprinting = sprinting;
            g.client_sprinting = sprinting;
            if let Some(m) = g.motion.as_mut() {
                let _ = m.set_sprint_modifier(sprinting);
            }
        });
    }
    /// The client started a use the server ignores: it is told again that it uses nothing
    /// (`LocalPlayer.onSyncedDataUpdated` stops it), or it would go on, slowed, until the key is let go.
    pub(super) fn refuse_use(&mut self, i: usize) {
        self.guests
            .update(i, |g| g.tell_living(g.living_flags & !1));
    }
    pub(super) fn process_inbox(
        &mut self,
        i: usize,
        ctx: &mut TickCtx,
        events: &mut Vec<HostEvent>,
        begin: bool,
        held: &mut bool,
        dig_started: &mut bool,
        after_use: &mut bool,
        crossing_held: &mut bool,
    ) -> bool {
        let mut credits = Vec::new();
        // A click's trailing hand uses follow a preceding use (#29184), never a non-use hold
        // (a passage crossing, an attack or a sleep command) that holds the rest of the turn.
        // `after_use` lives in the drain: a packet held for the mods' ruling resumes the turn.
        // ServerGamePacketListenerImpl.tickPlayer ran between the last
        // tick's packets and these: resetPosition, and the moves it counted.
        if begin {
            self.guests.update(i, |g| {
                g.first_good = g.position;
                g.known_moves = g.received_moves;
                // ServerPlayer.tick: tickClientLoadTimeout.
                g.load_timeout = g.load_timeout.saturating_sub(1);
                if g.restart_grace.is_some() && !g.restart_protected() {
                    g.restart_grace = None;
                }
                // The game has handled last tick's events: what it left (a use it dropped) is not this tick's.
                if g.unhandled.is_empty() {
                    g.use_on_waits.clear();
                }
            });
            self.release_chat(i);
        }
        // An action the game runs after this pass has a move queued behind it: the
        // move waits for the next tick, but what the client sent right after the
        // action, before that move, is still handled with it, as vanilla handles
        // every packet of the tick in order: the arm swing (it starts the attack
        // strength again, #7817), another drop (holding key.drop sends several a
        // tick; each reads the same position and slot as the one before it, #24560)
        // and the first START of the turn: MultiPlayerGameMode.startDestroyBlock sends the
        // ABORT of a dig it left and the START of the next block together, and a START
        // left for the next tick behind its ABORT took two server ticks for each
        // client tick, so insta-mined drops fell further and further behind (#28642).
        // Only one START a turn, and no ABORT or STOP after it: the game breaks a one-hit
        // block in the player tick, from its one dig slot, so a second START or a stale
        // ABORT handled before then would take the break away. And the other uses of a click
        // (Minecraft.startUseItem tries one hand, then the other), unless a START comes before
        // them: they need the block gone (#29184).
        loop {
            // What came with the player from another game is done first (`Guest::unhandled`): what is read
            // meanwhile would pile up behind it with its credit given back.
            if !self.guests[i].unhandled.is_empty() {
                break;
            }
            if self.discard_closed_input(i) || self.holds_for_move(i) {
                if self.pause_for_move(i, &mut credits, events) {
                    return true;
                }
                break;
            }
            if *held
                && !matches!(
                    self.guests[i].inbox.front(),
                    Some(
                        InboxItem::Packet(S::Punch(_), _)
                            | InboxItem::Packet(
                                S::PlayerAction(play::PlayerAction { action: 4 | 5, .. }),
                                _
                            )
                            | InboxItem::Raw(_, _)
                    )
                )
                && !(!*dig_started
                    && matches!(
                        self.guests[i].inbox.front(),
                        Some(InboxItem::Packet(
                            S::PlayerAction(play::PlayerAction { action: 0, .. }),
                            _
                        ))
                    ))
                && !(*after_use
                    && !*dig_started
                    && matches!(
                        self.guests[i].inbox.front(),
                        Some(InboxItem::Packet(
                            S::UseItemOn(_) | S::UseItem(_) | S::Interact(_),
                            _
                        ))
                    ))
            {
                break;
            }
            let Some(entry) = self.guests.update(i, |g| g.inbox.pop_front()) else {
                break;
            };
            let packet = match entry {
                InboxItem::Raw(delivery, credit) => {
                    if yield_raw(delivery, credit, events, &mut credits) {
                        return true;
                    }
                    continue;
                }
                InboxItem::Kept(packet, credit) => {
                    let Some((packet, credit)) = self.hold_chat(i, packet, credit, events) else {
                        continue;
                    };
                    credits.extend(credit);
                    packet
                }
                InboxItem::Packet(packet, credit) => {
                    let heard_conn = self.guests[i].conn;
                    let Some((packet, credit)) =
                        self.hear_or_keep(heard_conn, packet, credit, &mut credits, events)
                    else {
                        return true;
                    };
                    let Some((packet, credit)) = self.hold_chat(i, packet, credit, events) else {
                        continue;
                    };
                    credits.extend(credit);
                    packet
                }
            };
            let conn = self.guests[i].conn;
            // ServerPlayer.resetLastActionTime: every handler of a player's
            // own action resets it, movement only when it moved
            // (handlePlayerKnownMovement), PlayerInput once loaded.
            let acted = activity::counts_as_activity(
                &packet,
                self.guests[i].client_loaded(),
                self.guests[i].vehicle_good,
                |to| self.moved_far(i, to),
            );
            if acted || matches!(&packet, S::PickItemFromBlock(_) | S::PickItemFromEntity(_)) {
                let guest = &self.guests[i];
                if guest.restart_grace.is_some()
                    && guest.client_loaded()
                    && !matches!(&packet, S::PlayerInput(p) if p.flags == 0)
                    && !matches!(&packet, S::SetCarriedItem(p) if p.slot as usize == guest.selected)
                {
                    guest.restart_action(std::time::Instant::now());
                }
            }
            if acted {
                let value = self.ticks;
                self.guests
                    .update(i, |guest| guest.last_action_tick = value);
            }
            self.anticheat_packets_heard(i, &packet, events);
            match packet {
                // hasClientLoaded: these handlers ignore the player's actions until
                // the client says the level around it is loaded (or 60 ticks pass),
                // and while it is dead.
                S::PlayerAction(_)
                | S::UseItemOn(_)
                | S::UseItem(_)
                | S::Attack(_)
                | S::Interact(_)
                | S::SpectatorAction(_)
                | S::PlayerCommand(_)
                    if !self.guests[i].client_loaded() => {}
                // While landing on a server trip (matching `move_player`), block
                // gameplay actions, but preserve sprint-state reports (1 = START_SPRINTING,
                // 2 = STOP_SPRINTING) and acknowledge discarded predicted block/item
                // interactions so client predictions do not stay unresolved.
                // What the client did with its own hands stands on its side and is never sent again, and
                // vanilla has no such wait: a RELEASE_USE_ITEM (6) or CANCEL_USE_ITEM (7) dropped here leaves
                // the server using an item the client let go. Held by a teleport the player is already where
                // they act from, so their drops (4, 5) and hand swaps (8) are handled too; on any other trip
                // they get their slots back.
                S::PlayerAction(p)
                    if self.guests[i].landing
                        && !matches!(p.action, 6 | 7)
                        && !(self.guests[i].tp_held && matches!(p.action, 4 | 5 | 8)) =>
                {
                    match p.action {
                        0..=3 => self.ack(conn, p.sequence),
                        4 | 5 => self.send_inventory(i),
                        _ => {}
                    }
                }
                S::UseItemOn(p) if self.guests[i].landing => {
                    self.ack(conn, p.sequence);
                }
                S::UseItem(p) if self.guests[i].landing => {
                    self.ack(conn, p.sequence);
                    self.refuse_use(i);
                }
                S::Attack(_) | S::Interact(_) | S::SpectatorAction(_) if self.guests[i].landing => {
                }
                S::PlayerCommand(p) if self.guests[i].landing && !matches!(p.action, 1 | 2) => {}
                // handleAcceptTeleportPacket.
                S::AcceptTeleportation(p) => {
                    let recording = self.recording();
                    let g = &self.guests[i];
                    if p.id == g.teleport_counter && g.awaiting_teleport.is_none() {
                        self.kick(conn, invalid_movement());
                        continue;
                    }
                    if let Some((id, at)) = g.awaiting_teleport
                        && id == p.id
                    {
                        if p.x.is_nan()
                            || p.y.is_nan()
                            || p.z.is_nan()
                            || !p.yaw.is_finite()
                            || !p.pitch.is_finite()
                        {
                            self.kick(conn, invalid_movement());
                            continue;
                        }
                        self.guests.update(i, |g| {
                            g.position = at;
                            g.awaiting_teleport = None;
                            g.teleport_barrier_ping = None;
                            // The prediction's replay starts again where the client now is.
                            if recording {
                                let kept = g.awaiting_keeps_motion;
                                let flying = g.abilities.flying;
                                g.record
                                    .get_or_insert_default()
                                    .teleported_with_flight(at, kept, flying);
                            }
                        });
                        let rot = (p.yaw, p.pitch);
                        self.position_change(
                            i,
                            at,
                            rot,
                            0,
                            (true, true),
                            Hearing::Confirmation,
                            ctx,
                            events,
                        );
                    }
                }
                // handlePlayerAbilities: the client flies only if it may.
                S::PlayerAbilities(p) => {
                    self.guests.update(i, |g| {
                        let flying = p.flags & 2 != 0 && g.abilities.may_fly;
                        // The change is the game's to announce (the mods may refuse it).
                        if flying != g.abilities.flying {
                            g.abilities.flying = flying;
                            events.push(HostEvent::Flight { conn, flying });
                        }
                    });
                }
                S::MovePlayerPos(p) => {
                    self.move_player(i, Some([p.x, p.y, p.z]), None, p.flags, ctx, events);
                }
                S::MovePlayerPosRot(p) => {
                    let (pos, rot) = ([p.x, p.y, p.z], (p.yaw, p.pitch));
                    self.move_player(i, Some(pos), Some(rot), p.flags, ctx, events);
                }
                S::MovePlayerRot(p) => {
                    self.move_player(i, None, Some((p.yaw, p.pitch)), p.flags, ctx, events);
                }
                S::MovePlayerStatus(p) => {
                    self.move_player(i, None, None, p.flags, ctx, events);
                }
                S::CustomPayload(p)
                    if p.channel == horizon_protocol::player_displacement::CHANNEL =>
                {
                    // The echo and ordinary movement arrive on the same play stream.
                    self.guests
                        .update(i, |g| g.displacements.acknowledge(&p.data));
                }
                S::CustomPayload(p) if p.channel == horizon_protocol::chunk_ref::CHANNEL => {
                    self.chunk_miss(i, &p.data);
                }
                S::CustomPayload(p)
                    if p.channel == horizon_protocol::passage_sync::CROSS_CHANNEL =>
                {
                    *held = self.passage_leg(i, p, ctx, events);
                    *crossing_held = *held;
                    *after_use = false;
                }
                // handleAcceptPlayerLoad: markClientLoaded.
                S::PlayerLoaded(_) => {
                    self.guests.update(i, |g| {
                        g.loaded = true;
                        g.loading = false;
                        g.load_timeout = 0;
                        events.push(HostEvent::PlayerLoaded(conn));
                    });
                }
                // PlayerChunkSender.onChunkBatchReceivedByClient.
                S::ChunkBatchReceived(p) => {
                    self.guests.update(i, |g| {
                        g.unacknowledged = g.unacknowledged.saturating_sub(1);
                        // Worker decoding can put a batch's start and finish on different
                        // frames. Keep the in-process owner at its own cap so waiting
                        // for a frame cannot throttle delivery to one column per tick.
                        if g.address == super::conn::MEMORY_ADDRESS {
                            g.chunks_per_tick = MEMORY_CHUNKS_PER_TICK;
                            if g.unacknowledged == 0 {
                                g.batch_quota = 1.0;
                            }
                            g.max_unacknowledged = 10;
                            return;
                        }
                        if g.stale_batches > 0 {
                            g.stale_batches -= 1;
                            if g.unacknowledged == 0 {
                                g.batch_quota = 1.0;
                            }
                            return;
                        }
                        let most = if g.is_horizon() {
                            HORIZON_MAX_CHUNKS_PER_TICK
                        } else {
                            MAX_CHUNKS_PER_TICK
                        };
                        let requested = if p.chunks_per_tick.is_nan() {
                            0.01
                        } else {
                            p.chunks_per_tick.clamp(0.01, most)
                        };
                        let congested = chunk_is_throttled(g);
                        if congested {
                            let damped = (g.chunks_per_tick * 0.5).max(CHUNK_THROTTLE_BATCH as f32);
                            g.chunks_per_tick = requested.min(damped);
                            g.max_unacknowledged = g.max_unacknowledged.saturating_sub(1).max(1);
                        } else {
                            let growth_cap = (g.chunks_per_tick * CHUNK_MAX_RATE_GROWTH)
                                .max(CHUNK_INITIAL_PER_TICK);
                            g.chunks_per_tick = requested.min(growth_cap);
                            g.max_unacknowledged = (g.max_unacknowledged + 1).min(10);
                        }
                        if g.unacknowledged == 0 {
                            g.batch_quota = 1.0;
                        }
                    });
                }
                S::Pong(p) => {
                    let heard = self.anticheat_pong(i, p.id);
                    let ticks = self.ticks;
                    self.guests.update(i, |g| {
                        // The pings still out when this one was answered, by tick
                        // distance: the record's own count misses those sent before
                        // the first pong made it, and would seed the baseline at 0.
                        // A mod's ping has its own id, which says nothing of the queue.
                        if let Some(last) = g
                            .record
                            .as_deref()
                            .and_then(|r| r.last_pinged())
                            .filter(|_| heard)
                        {
                            let unanswered = last.saturating_sub(u64::from(p.id as u32));
                            match g.chunk_baseline_pings {
                                None => {
                                    g.chunk_baseline_pings = Some(unanswered);
                                    g.chunk_baseline_tick = ticks;
                                }
                                Some(base) if unanswered < base => {
                                    g.chunk_baseline_pings = Some(unanswered);
                                    g.chunk_baseline_tick = ticks;
                                }
                                Some(base)
                                    if unanswered > base
                                        && g.unacknowledged == 0
                                        && ticks.saturating_sub(g.chunk_baseline_tick) >= 100 =>
                                {
                                    g.chunk_baseline_pings = Some(base + 1);
                                    g.chunk_baseline_tick = ticks;
                                }
                                _ => {}
                            }
                        }
                    });
                    // The event only tells the mods, and only of an answer to a ping the server
                    // sent (used up by it): nothing is queued for the rest, or with no listener.
                    // Without a listener the ledger is still kept, so one listening later is not
                    // fed stale pings.
                    let answers_a_ping = self.guests.get(i).is_some_and(|g| {
                        g.pings
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .answered(p.id, std::time::Instant::now())
                    });
                    if self.pong_listened && answers_a_ping {
                        events.push(HostEvent::Pong { conn, id: p.id });
                    }
                }
                // ServerGamePacketListenerImpl.handlePingRequest: echo on this connection.
                S::PingRequest(p) => self.send_to(conn, &C::PongResponse(p)),
                // handleAttack is the game's too: a move queued behind an attack would move
                // the player (or land them on the ground, losing a falling attack's critical
                // hit) before the game checks their reach and state.
                S::Attack(p) => {
                    self.guests.update(i, |g| g.anticheat.digs.released());
                    if !self.anticheat_attack(i, p.id, ctx, events) {
                        events.push(HostEvent::Packet(conn, Box::new(S::Attack(p))));
                        *held = self.move_queued(i);
                        *after_use = false;
                    } else {
                        self.record_rejected_attack(i, p.id);
                    }
                }
                S::Punch(p) => {
                    self.anticheat_swing(i);
                    events.push(HostEvent::Packet(conn, Box::new(S::Punch(p))));
                }
                S::ClientTickEnd(_) => {
                    // handleClientTickEnd: no move this tick, no known movement.
                    // A rider's move came with its vehicle's packet, not its own.
                    // The movement reset is queued behind the packets already handed
                    // to the game: a MoveVehicle of this drain sets the movement when
                    // the game dispatches it, and the reset must keep that move for the
                    // tick, not zero it before the move runs (vanilla's main thread
                    // handles the two in packet order). The position flag and the
                    // anticheat tick end have no queued move to wait for.
                    // A player's own moves were made in this drain already: what this tick
                    // ended with goes along, before a later client tick's move changes it.
                    let known = self.guests.update(i, |g| {
                        let sprinting = g.client_sprinting && g.position_this_tick;
                        g.anticheat.inventory_tracker.tick_end(sprinting);
                        g.position_this_tick = false;
                        g.anticheat.digs.tick_end();
                        g.vehicle.is_none().then(|| g.end_movement_tick())
                    });
                    events.push(HostEvent::TickEnd(conn, known));
                    self.anticheat_tick_end(i, events);
                }
                // ServerGamePacketListenerImpl.handleRecipeBookSeenRecipePacket:
                // the display the player looked at stops being a new one, so
                // the next `RecipeBookAdd` it is sent does not animate.
                S::RecipeBookSeenRecipe(p) => {
                    let seen = self
                        .sync
                        .advancements
                        .recipe_of_display(p.recipe)
                        .map(str::to_owned);
                    if let Some(id) = seen {
                        self.guests
                            .update(i, |g| g.recipe_book.remove_highlight(&id));
                    }
                }
                // ServerGamePacketListenerImpl.handleSeenAdvancements: the tab the
                // player opened, kept when it names a root with a display
                // (`PlayerAdvancements.setSelectedTab` leaves the tab empty otherwise),
                // and answered with the tab it now keeps when that changed. An id the
                // server has no advancement for changes nothing.
                S::SeenAdvancements(p) => {
                    if p.action == 0
                        && let Some(id) = p.tab
                        && let Some(keep) = self.sync.advancements.selectable(&id)
                    {
                        let tab = keep.then_some(id);
                        self.guests.update(i, |g| {
                            if g.selected_tab != tab {
                                g.selected_tab = tab.clone();
                                g.send(&C::SelectAdvancementsTab(play::SelectAdvancementsTab {
                                    tab,
                                }));
                            }
                        });
                    }
                }
                // ServerGamePacketListenerImpl.handleRecipeBookChangeSettingsPacket.
                S::RecipeBookChangeSettings(p) => {
                    if let Some(book) = crate::recipe_book::BookType::ALL.get(p.book_type as usize)
                    {
                        self.guests.update(i, |g| {
                            let settings = &mut g.recipe_book;
                            let changed = settings.open[book.index()] != p.open
                                || settings.filtering[book.index()] != p.filtering;
                            settings.open[book.index()] = p.open;
                            settings.filtering[book.index()] = p.filtering;
                            if changed {
                                events.push(HostEvent::RecipeBookSettings {
                                    conn,
                                    book: p.book_type,
                                    open: p.open,
                                    filtering: p.filtering,
                                });
                            }
                        });
                    }
                }
                S::ClientInformation(info) => {
                    let (was_hat, hat, chat_vis_changed) = self.guests.update(i, |g| {
                        // PlayerModelPart.HAT (bit 6): the tab list shows the hat layer.
                        let was_hat = g.info.model_customisation & 0x40 != 0;
                        let was_chat_vis = g.info.chat_visibility;
                        // max(2).min(view), not clamp: a live management value
                        // below 2 would cross the bounds and panic (horizon-rust/horizon#8118).
                        g.view_distance = i32::from(info.view_distance)
                            .max(2)
                            .min(self.config.view_distance);
                        let old_info = self.mods_loaded.then(|| Box::new(g.info.clone()));
                        g.info = info;
                        if let Some(old) = old_info {
                            let new = Box::new(g.info.clone());
                            events.push(HostEvent::ClientInformation(conn, old, new));
                        }
                        g.center = None;
                        let hat = g.info.model_customisation & 0x40 != 0;
                        let chat_vis_changed = g.info.chat_visibility != was_chat_vis;
                        // The status sample lists the player only if they allow it.
                        self.lan.shared.set_listed(g.uuid, g.info.allows_listing);
                        (was_hat, hat, chat_vis_changed)
                    });
                    if chat_vis_changed
                        && self.guests[i].placed
                        && self.guests[i].participates_online()
                    {
                        self.publish_guest(&self.guests[i]);
                    }
                    // ServerGamePacketListenerImpl.handleClientInformation: UPDATE_HAT to everyone.
                    if hat != was_hat {
                        self.broadcast_tab(&C::PlayerInfoUpdate(play::PlayerInfoUpdate {
                            actions: 128,
                            entries: vec![play::PlayerInfo {
                                uuid: self.guests[i].uuid,
                                show_hat: Some(hat),
                                ..Default::default()
                            }],
                        }));
                    }
                }
                S::PlayerInput(p) => {
                    self.guests.update(i, |g| {
                        g.input = p.flags;
                        if g.client_loaded() {
                            // The events only tell the mods: nothing is queued with none loaded.
                            let listening = self.mods_loaded;
                            if listening {
                                events.push(HostEvent::Input {
                                    conn,
                                    flags: i32::from(p.flags),
                                });
                            }
                            let sneaking = p.flags & 32 != 0;
                            if g.sneaking != sneaking {
                                g.sneaking = sneaking;
                                if listening {
                                    events.push(HostEvent::Sneak { conn, sneaking });
                                }
                            }
                        }
                    });
                    // handlePlayerInput only records keys and updates crouching.
                    // Sprinting persists after the sprint key is released (or
                    // starts with a double tap); PlayerCommand changes it.
                }
                S::PlayerCommand(p) => match p.action {
                    // OPEN_INVENTORY (the ridden mount's inventory) and
                    // START_FALL_FLYING (checked against the guest's chest slot
                    // and effects) are the game's.
                    // START_RIDING_JUMP and STOP_RIDING_JUMP: the vehicle's
                    // PlayerRideableJumping (handleStartJump / handleStopJump).
                    3..=6 => {
                        events.push(HostEvent::Packet(conn, Box::new(S::PlayerCommand(p))));
                    }
                    1 | 2 => {
                        let sprinting = p.action == 1;
                        let changed = self.guests[i].sprinting != sprinting;
                        self.set_sprinting(i, sprinting);
                        // The game tells the mods of a change.
                        if changed {
                            events.push(HostEvent::Packet(conn, Box::new(S::PlayerCommand(p))));
                        }
                    }
                    // STOP_SLEEPING: the game wakes the guest after the mods hear it
                    // (`stopSleepInBed`), and the rest of this turn waits for that wake:
                    // a move sent after it must not run while the guest still sleeps.
                    0 => {
                        events.push(HostEvent::Packet(conn, Box::new(S::PlayerCommand(p))));
                        *held = true;
                        *after_use = false;
                    }
                    _ => {}
                },
                S::Chat(c) => self.handle_chat(i, c, events),
                S::ChatAck(p) => self.chat_ack(i, p.offset, events),
                S::ChatSessionUpdate(p) => self.chat_session_update(i, p, events),
                // handlePlayerAction is the game's, run after this pass, and a move
                // queued behind it waits for the next tick, as vanilla handles the
                // packets in order. For a dig starting, stopping or finishing, the
                // move is checked against the block the player just broke and falls
                // through, so it would be sent back. A drop, a RELEASE_USE_ITEM (a
                // bow's arrow, a trident, a spear) and a stab use the player's
                // position and known movement now (#8423): shot after the move, an
                // arrow left the position of the tick after the release, a tick
                // ahead of the camera's instead of a tick behind it. A STAB (9) does
                // not hold the move: held a tick, the jump the move carries
                // (handlePlayerPositionChange's jumpFromGround) ran a tick after the
                // Lunge's impulse, and the server took two moves in the next tick
                // (lunge_motion, every jump phase).
                S::PlayerAction(p) => {
                    self.anticheat_dig_packet(i, p.action, p.pos);
                    let (stab, now) = (p.action == 9, self.ticks);
                    // RELEASE_USE_ITEM and CANCEL_USE_ITEM, for the prediction's record: in the
                    // tick being heard. SWAP_ITEM_WITH_OFFHAND gives the hand in use the other's
                    // item, and the client goes on using only the same item
                    // (`LivingEntity.updatingUsingItem`).
                    let swapped = |g: &Guest| {
                        let main = g.inventory.get(g.selected).and_then(Option::as_ref);
                        main.map(|s| &s.item) != g.offhand.as_ref().map(|s| &s.item)
                    };
                    self.guests.update(i, |g| {
                        if matches!(p.action, 6 | 7) {
                            g.release_heard = Some(now);
                        }
                        let stops = p.action == 6 || p.action == 7 || (p.action == 8 && swapped(g));
                        if g.heard_use.is_some() && stops {
                            g.heard_use = None;
                            if let Some(record) = g.record.as_mut() {
                                record.released();
                            }
                        }
                    });
                    *dig_started |= p.action == 0;
                    events.push(HostEvent::Packet(conn, Box::new(S::PlayerAction(p))));
                    // The crossing's hold outlasts this action's own: only the passage
                    // decision ends it, not a START or a drop the hold let through.
                    *held = *crossing_held || (!stab && self.move_queued(i));
                }
                // handleUseItem uses the player's position and known movement now:
                // a later move must not overtake a throw before the game runs it.
                S::UseItem(p) => {
                    let (off_hand, sequence, now) = (p.hand == 1, p.sequence, self.ticks);
                    events.push(HostEvent::Packet(conn, Box::new(S::UseItem(p))));
                    self.guests.update(i, |g| {
                        (g.heard_use, g.use_heard) = (Some(off_hand), Some(now));
                        if let Some(record) = g.record.as_mut() {
                            record.used(sequence);
                        }
                    });
                    *held = *held || self.move_queued(i);
                    *after_use = true;
                }
                // handleSetCarriedItem is the game's. For the prediction's record: a main-hand use
                // stops on the client where the new slot holds another item, in the tick being
                // heard.
                S::SetCarriedItem(p) => {
                    self.guests.update(i, |g| {
                        let item = |slot: usize| {
                            let stack = g.inventory.get(slot).and_then(Option::as_ref);
                            stack.map(|s| s.item.clone())
                        };
                        let to = usize::try_from(p.slot).ok();
                        if g.heard_use == Some(false)
                            && to.is_some_and(|to| item(to) != item(g.selected))
                        {
                            g.heard_use = None;
                            if let Some(record) = g.record.as_mut() {
                                record.released();
                            }
                        }
                    });
                    events.push(HostEvent::Packet(conn, Box::new(S::SetCarriedItem(p))));
                }
                // handleUseItemOn is the game's too, and BlockItem.canPlace checks
                // the player's box where they clicked from (Level.isUnobstructed), as
                // their client's prediction did. After the move behind it, a player
                // jumping up a pillar was already clear of the cell their client had
                // refused: the block went down without the place sound that only the
                // placer's client plays (BlockItem.place's playSound(player, ...)).
                S::UseItemOn(p) => {
                    self.block_used(i, p.pos, p.face);
                    let waiting = self.guests[i].awaiting_teleport.is_some();
                    self.guests.update(i, |g| {
                        g.use_on_waits.push_back(waiting);
                        if let Some(record) = g.record.as_mut() {
                            record.block_used(p.sequence);
                        }
                    });
                    events.push(HostEvent::Packet(conn, Box::new(S::UseItemOn(p))));
                    *held = *held || self.move_queued(i);
                    *after_use = true;
                }
                // handleInteract is the game's too, like handleAttack above: a move queued
                // behind it waits for the next tick.
                S::Interact(p) => {
                    events.push(HostEvent::Packet(conn, Box::new(S::Interact(p))));
                    *held = *held || self.move_queued(i);
                    *after_use = true;
                }
                // ContainerInput's codec (ByIdMap, OutOfBoundsStrategy.ZERO) reads an
                // unknown click type as PICKUP.
                S::ContainerClick(mut p) => {
                    if !(0..=6).contains(&p.input) {
                        p.input = 0;
                    }
                    self.guests
                        .update(i, |g| g.anticheat.inventory_tracker.arrived());
                    events.push(HostEvent::Packet(conn, Box::new(S::ContainerClick(p))));
                }
                // ServerboundSelectBundleItemPacket's constructor: no index below -1.
                S::SelectBundleItem(p) if p.index < -1 => {
                    let reason = format!("Invalid selectedItemIndex: {}", p.index);
                    self.kick(conn, literal(&reason));
                }
                other => events.push(HostEvent::Packet(conn, Box::new(other))),
            }
        }
        events.push(HostEvent::InputCredits(credits));
        false
    }
    /// `handleClientTickEnd`'s movement reset (`ServerGamePacketListenerImpl.java:2256`),
    /// applied by the game when it reaches the queued [`HostEvent::TickEnd`]: after the
    /// `MoveVehicle` packets queued before it, so a rider's move of the tick is kept and
    /// only a tick with no move of either zeroes the known movement. A guest that left
    /// mid-drain has nothing to reset.
    /// `known` is the event's: what a player on foot ended the tick with, which a move since keeps
    /// from being set.
    pub fn client_tick_end(&mut self, conn: u32, known: Option<TickMovement>) {
        let Some(i) = self.guests.connection_index(conn) else {
            return;
        };
        self.guests.update(i, |g| {
            // One that got on a vehicle in that tick and moved it ends the tick of that move too.
            let end = known.filter(|_| g.vehicle.is_none() || !g.movement_this_tick);
            let end = end.unwrap_or_else(|| g.end_movement_tick());
            g.leave_movement_tick(end);
            g.click_taken = None;
            g.anticheat.handled_ticks += 1;
        });
    }
    /// ServerGamePacketListenerImpl.handleMovePlayer.
    pub(super) fn move_player(
        &mut self,
        i: usize,
        pos: Option<[f64; 3]>,
        rot: Option<(f32, f32)>,
        flags: u8,
        ctx: &TickCtx,
        events: &mut Vec<HostEvent>,
    ) {
        let shape = (pos.is_some(), rot.is_some());
        let conn = self.guests[i].conn;
        // containsInvalidValues, on the packet's values (0 where it has none).
        let (yaw, pitch) = rot.unwrap_or_default();
        if pos.is_some_and(|p| p.iter().any(|v| v.is_nan()))
            || !yaw.is_finite()
            || !pitch.is_finite()
        {
            self.kick(conn, invalid_movement());
            return;
        }
        // A position sent before a server displacement was seen is still in the old
        // coordinate frame. Rotation-only/status reports already use the current position.
        if self.guests[i].displacements.expired(self.ticks) {
            // A missing echo leaves the coordinate frame ambiguous. Resynchronize
            // rather than applying the same translation to reports indefinitely.
            self.resend_teleport(i, None);
            return;
        }
        let pos = pos.map(|p| self.guests[i].displacements.rebase(p));
        if self.anticheat.is_some() {
            self.anticheat_moved(i, pos, rot, flags);
            self.anticheat_rotation(i, rot, events);
        }
        let repeated = self.guests.update(i, |g| {
            if pos.is_some() {
                if g.position_this_tick {
                    return true;
                }
                g.position_this_tick = true;
            }
            false
        });
        if repeated {
            self.kick(conn, invalid_movement());
            return;
        }
        let g = &self.guests[i];
        // handleMovePlayer: nothing moves before the client has loaded.
        if g.landing || !g.client_loaded() {
            return;
        }
        // updateAwaitingTeleport: moves wait for the client to accept the
        // teleport, which is sent again after 20 ticks without an answer.
        // Never rotate `teleport_counter` while a causal post-teleport ping barrier
        // or congestion/RTT fallback shows the prior teleport has not round-tripped yet.
        if let Some((_, at)) = g.awaiting_teleport {
            if self.teleport_resend_due(g) {
                let claim = pos.unwrap_or(g.position);
                self.note_pullback(i, Cause::Unanswered, at, claim, ctx);
                self.resend_teleport(i, Some(at));
            }
            return self.snap_rotation(i, rot);
        }
        let to = pos.unwrap_or(g.position);
        let rot = rot.unwrap_or((g.yaw, g.pitch));
        self.position_change(i, to, rot, flags, shape, Hearing::Heard, ctx, events);
    }
    /// Whether an unanswered `awaiting_teleport` should be resent with a new id.
    ///
    /// Vanilla resends after 20 ticks, which assumes low latency. Over FIFO TCP, rotating
    /// `teleport_counter` before the client has processed the prior `PlayerPosition` drops its
    /// eventual `AcceptTeleportation` and livelocks the player frozen in place.
    pub(super) fn teleport_resend_due(&self, g: &Guest) -> bool {
        let elapsed = self.ticks.saturating_sub(g.teleport_tick);
        if elapsed <= 20 {
            return false;
        }
        // Causal FIFO TCP barrier: when tick-end pings are active, `teleport_barrier_ping` is
        // the first `Ping` queued strictly after the pending `PlayerPosition`. Both vanilla and
        // Horizon clients answer `Ping` on the main thread in packet order after `PlayerPosition`:
        // - If the client has not answered that ping yet, the teleport is still in transit/queued.
        // - Once the client has answered at or past `barrier` without confirming the teleport,
        //   vanilla's 20-tick resend fires normally.
        if let Some(barrier) = g.teleport_barrier_ping
            && let Some(record) = g.record.as_deref()
            && record.last_pinged().is_some_and(|p| p >= barrier)
        {
            return record.seen().is_some_and(|seen| seen >= barrier);
        }
        // Fallback when no post-teleport ping barrier is active (anticheat/recording disabled,
        // region clock handover, or tests driving `Record` directly): extend the 20-tick timer
        // to cover observed unanswered-ping backlog, measured KeepAlive RTT, and queued outbound
        // bytes without a low cap that would re-trigger livelock during multi-second stalls.
        let unanswered = g.record.as_deref().map_or(0, |r| r.unanswered());
        let pending = g.sender.pending.load(std::sync::atomic::Ordering::Relaxed);
        let rtt_ms = g.latency.load(std::sync::atomic::Ordering::Relaxed).max(0) as u64;
        let mut wait = 20u64;
        if unanswered > 10 {
            wait = wait.max(unanswered.saturating_add(15));
        }
        if rtt_ms > 500 {
            let rtt_ticks = rtt_ms.saturating_add(49) / 50;
            wait = wait.max(rtt_ticks.saturating_mul(2).saturating_add(20));
        }
        if pending >= 64 << 10 {
            let drain_ticks = (pending as u64 / 800).max(60);
            wait = wait.max(drain_ticks);
        }
        elapsed > wait
    }
    /// `handleMovePlayer` while a teleport awaits its accept (`updateAwaitingTeleport`): the move's
    /// position is ignored, its turn is not: `absSnapRotationTo(Mth.wrapDegrees(yRot),
    /// Mth.wrapDegrees(xRot))`, which clamps the pitch to 90 degrees either way. A move without a
    /// turn carries the player's own, so it changes nothing. `handleUseItem` turns the player the
    /// same way. A value that isn't finite is dropped and the old one kept, as
    /// `Entity.setYRot`/`setXRot` do.
    pub fn snap_rotation(&mut self, i: usize, rot: Option<(f32, f32)>) {
        if let Some((yaw, pitch)) = rot {
            self.guests.update(i, |g| {
                if yaw.is_finite() {
                    g.yaw = wrap_degrees(yaw);
                }
                if pitch.is_finite() {
                    g.pitch = wrap_degrees(pitch).clamp(-90.0, 90.0);
                }
            });
        }
    }
    /// ServerGamePacketListenerImpl.handlePlayerPositionChange.
    pub(super) fn position_change(
        &mut self,
        i: usize,
        to: [f64; 3],
        (yaw, pitch): (f32, f32),
        flags: u8,
        (has_position, has_rotation): (bool, bool),
        hearing: Hearing,
        ctx: &TickCtx,
        events: &mut Vec<HostEvent>,
    ) {
        let (frozen, (check, elytra_check)) = (self.ticking.1, self.movement_checks);
        let loop_context = &self.loop_context;
        let to = [
            to[0].clamp(-3.0E7, 3.0E7),
            to[1].clamp(-2.0E7, 2.0E7),
            to[2].clamp(-3.0E7, 3.0E7),
        ];
        let (yaw, pitch) = (wrap_degrees(yaw), wrap_degrees(pitch));
        let begin = self.guests.update(i, |g| {
            let owner = self.singleplayer_owner == Some(g.uuid);
            // A passenger only turns: its vehicle carries it (absSnapTo where it is).
            if g.vehicle.is_some() {
                (g.yaw, g.pitch) = (yaw, pitch);
                g.release_tickets();
                return std::ops::ControlFlow::Break((false, None));
            }
            let d = [0, 1, 2].map(|k| to[k] - g.first_good[k]);
            let moved = d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
            // A launch's look is the one its own move, the first after the release, came with, as
            // the replay takes it.
            if let Some(launch) = g.riptide_launch.as_mut()
                && launch.look.is_none()
            {
                launch.look = Some(crate::lan::prediction::launch::view(yaw, pitch));
            }
            if g.sleeping {
                if moved > 1.0 {
                    (g.yaw, g.pitch) = (yaw, pitch);
                    return std::ops::ControlFlow::Break((true, None));
                }
                return std::ops::ControlFlow::Break((false, None));
            }
            // TickRateManager.runsNormally: not frozen (a frozen game's steps
            // are not counted either; Horizon's hub does not see them).
            if !frozen {
                g.received_moves += 1;
                let mut packets = g.received_moves - g.known_moves;
                if packets > 5 {
                    packets = 1;
                }
                // shouldCheckPlayerMovement (never the single-player owner).
                if !owner && check && (!g.fall_flying || elytra_check) {
                    let limit = if g.fall_flying { 300.0 } else { 100.0 };
                    // `movedDist - expectedDist` (getDeltaMovement): the velocity
                    // the server last simulated for the guest is expected
                    // movement, not a violation — a landing glide keeps its speed.
                    let expected = g.motion.as_ref().map_or(0.0, |m| {
                        let v = m.velocity;
                        v.x * v.x + v.y * v.y + v.z * v.z
                    });
                    // `player_move_check` is not asked for a spectator, whom the collision
                    // checks never refuse either.
                    if moved - expected > limit * f64::from(packets)
                        && (g.spectator()
                            || !crate::move_gate::move_check_allowed(
                                loop_context,
                                g.uuid,
                                &g.name,
                                mod_api::MoveFail::TooQuickly,
                            ))
                    {
                        events.push(HostEvent::Warn(format!(
                            "{} moved too quickly! {},{},{}",
                            g.name,
                            horizon_core::java_number::double_to_string(d[0]),
                            horizon_core::java_number::double_to_string(d[1]),
                            horizon_core::java_number::double_to_string(d[2])
                        )));
                        // A client this far behind the pings hears the server late and sends
                        // its moves in a heap: vanilla still sends it back, but it is no
                        // teleport, as long as the replay still has backlog ticks to excuse
                        // ([`prediction::LAG_PINGS`], [`prediction::LAG_COST`]).
                        use crate::lan::prediction::{LAG_COST, LAG_PINGS};
                        let lagging = g.pings.lock().is_ok_and(|p| p.len() as u64 >= LAG_PINGS)
                            && g.replay
                                .as_deref()
                                .is_some_and(|r| r.lag_credit >= LAG_COST);
                        let post_tp_lag = g.loading || lagging;
                        // A Riptide launch the packets told of goes this far when its ticks
                        // are heard together: vanilla's limit still sends it back, but where it
                        // went the way the launch takes it, it is no jump that no one can make.
                        let launched = g
                            .riptide_launch
                            .zip(g.record.as_deref())
                            .is_some_and(|(l, r)| l.explains(r.ended(), to));
                        let blatant = if post_tp_lag || launched {
                            None
                        } else {
                            blatant_moved_too_quickly(d, moved - expected, packets, g.fall_flying)
                        };
                        return std::ops::ControlFlow::Break((true, blatant));
                    }
                }
            }
            std::ops::ControlFlow::Continue(g.position)
        });
        let start = match begin {
            std::ops::ControlFlow::Continue(start) => start,
            std::ops::ControlFlow::Break((resend, blatant)) => {
                let handled = blatant
                    .filter(|_| {
                        self.anticheat
                            .as_deref()
                            .is_some_and(|ac| ac.config.runs(horizon_anticheat::Check::Blatant))
                    })
                    .is_some_and(|detail| {
                        let handled =
                            self.flag(i, horizon_anticheat::Check::Blatant, 15.0, &detail, events);
                        // A refused move weighs the most a gross tick does.
                        self.blatant_shadow(i, 1, 5.0);
                        handled
                    });
                if resend && !handled {
                    let cause = if self.guests[i].sleeping {
                        Cause::Sleeping
                    } else {
                        Cause::TooQuickly
                    };
                    let from = self.guests[i].position;
                    self.note_pullback(i, cause, from, to, ctx);
                    self.resend_teleport(i, None);
                }
                return;
            }
        };
        let super::hub::move_collision::MoveCheck {
            wrongly,
            refusal,
            stands,
            vertical_collision,
        } = self.collide_move(i, to, ctx);
        // Walking and a displacement may not commute at a wall. An old-frame
        // report that cannot be rebased legally must not move the server body,
        // but a teleport for it would discard the client's newer prediction.
        let stale_at_obstacle = refusal.is_some()
            && refusal != Some(Cause::Gate)
            && hearing == Hearing::Heard
            && has_position
            && self.guests[i].displacements.in_flight();
        if wrongly && !stale_at_obstacle {
            let line = format!("{} moved wrongly!", self.guests[i].name);
            events.push(HostEvent::Warn(line));
        }
        if let Some(cause) = refusal {
            self.guests.update(i, |g| {
                (g.yaw, g.pitch) = (yaw, pitch);
                if stale_at_obstacle {
                    g.head_yaw = yaw;
                }
            });
            if !stale_at_obstacle {
                self.note_pullback(i, cause, start, to, ctx);
                self.resend_teleport(i, Some(start));
            }
            return;
        }
        // The anticheat's `ground`: a claim of the ground with nothing to
        // stand on is dropped (no-fall, walking on water).
        let client_on_ground = flags & 1 != 0;
        let (mut flags, mut corrected, mut again) = (flags, false, false);
        if flags & 1 != 0 && self.anticheat.is_some() {
            use super::anticheat::GroundRefusal;
            match self.anticheat_ground(i, to, stands, ctx, events) {
                Some(GroundRefusal::Dropped) => (flags, corrected) = (flags & !1, true),
                Some(GroundRefusal::Again) => (flags, again) = (flags & !1, true),
                None => {}
            }
        }
        // clientIsFloating, from the move that is accepted: no upward-or-level
        // step onto something, nothing but air around the body, and nothing
        // that lets the player hover (the server's allow-flight, mayfly,
        // levitation, gliding, riptide). A move whose ground claim the anticheat dropped never counts:
        // a false claim ends in the anticheat's own kick, logged and told to the operators, or not at all.
        // One it dropped again without a flag (standing still where one was dropped) counts.
        // Standing on a vanilla-collidable entity is support, not hovering (see
        // `stands_on_solid_entity`), and `[anticheat] lenient_floating` (off by default)
        // additionally spares the Season 3 server's wider supports. Both are asked last,
        // after the blocks: a player the blocks already hold pays no entity scan.
        let hovers = !corrected && ctx.collision.is_some() && {
            let g = &self.guests[i];
            to[1] - g.position[1] >= -0.03125
                && !stands
                && !g.spectator()
                && !self.config.allow_flight
                // Abilities.mayfly, not the game mode: a survival player a mod lets fly hovers too.
                && !g.abilities.may_fly
                && g.effects.get("levitation").is_none()
                && !g.fall_flying
                && !g
                    .motion
                    .as_ref()
                    .is_some_and(|m| m.auto_spin_attack_ticks > 0)
                && self.no_blocks_around(i, to, ctx.world)
                && !self.stands_on_solid_entity(i, to, ctx)
        };
        // Nor does one made where the client can't fall yet (`hover_excused`): it hovers until its
        // level loads or the chunk comes, and floats once the server's deadline passes.
        let hover_excused = hovers && self.hover_excused(&self.guests[i], to);
        let floating = hovers && !hover_excused;
        // A glide's landing as the server sees it, for the prediction replay: a ground claim the
        // server's own collision supports where the gliding player ends up.
        let glide_support =
            flags & 1 != 0 && self.guests[i].fall_flying && self.supported(i, to, ctx);
        // handlePlayerPositionChange: a client that says it is on the ground while the last move
        // the server resolved came down onto nothing is sent the blocks under it again, so a
        // client that missed a block change cannot stand on air for good.
        //
        // A claim the anticheat refused, or one with nothing at all around the body, is a client
        // standing on a block the server doesn't have (a ghost block, from a placement or a break
        // it predicted wrong): it is told at once what is under the spot it claimed, and falls,
        // instead of claiming the ground with every move until a kick. Without the anticheat, as
        // vanilla: a floating claim is told the cells under the player once in 200 ticks.
        if corrected || again || (floating && flags & 1 != 0 && self.anticheat.is_some()) {
            self.send_blocks_under_claim(i, to, corrected || again, ctx);
        } else if flags & 1 != 0 && !self.guests[i].rests_on_ground {
            self.force_send_player_support_blocks(i, ctx);
        }
        let accepted = Accepted {
            to,
            yaw,
            pitch,
            flags,
            stands,
            vertical_collision,
            floating,
            hover_excused,
            glide_support,
            on_ground: client_on_ground,
            has_position,
            has_rotation,
        };
        self.accept_move(i, accepted, hearing, events);
    }
    /// `ServerGamePacketListenerImpl.noBlocksAround`: every block of the
    /// player's box grown by 0.0625 and stretched 0.55 down is air. Vanilla
    /// loads a chunk it reads; a chunk not loaded here yet (a player's first
    /// move after joining, before the spawn chunks are generated) is not
    /// known to be air, so it never makes the player float.
    pub(super) fn no_blocks_around(&self, i: usize, at: [f64; 3], world: &World) -> bool {
        let d = self.guests[i].dimensions();
        let half = f64::from(d.width) / 2.0 + 0.0625;
        let lo = [at[0] - half, at[1] - 0.0625 - 0.55, at[2] - half];
        let hi = [
            at[0] + half,
            at[1] + f64::from(d.height) + 0.0625,
            at[2] + half,
        ];
        no_blocks_in(world, lo, hi, &self.encoder)
    }
    /// Whether a solid stand-on entity supports a player whose feet are at `at`: vanilla's
    /// own supports always (below), and `[anticheat] lenient_floating`'s wider reach too
    /// when that option is on. Asked only for a move that would otherwise hover over air
    /// (`position_change`), so the common case pays nothing.
    ///
    /// Vanilla's `Entity.move` collides with `getEntityCollisions` before `clientIsFloating`
    /// is evaluated, and its server tick drops a standing player onto the entity again
    /// (`verticalCollisionBelow` before the next move), so standing still on one never
    /// floats. `Hub::collide`'s `stands` sees only a downward step of this move, which a
    /// still player does not send; support at the destination is the same fact.
    pub(super) fn stands_on_solid_entity(&self, i: usize, at: [f64; 3], ctx: &TickCtx) -> bool {
        if self.mod_box_supports(&self.guests[i], at) {
            return true;
        }
        let width = self.guests[i].dimensions().width;
        !ctx.entities.is_empty()
            && (ctx
                .entities
                .iter()
                .any(|e| vanilla_solid_entity_supports_feet(e, at, width))
                || (self
                    .anticheat
                    .as_ref()
                    .is_some_and(|ac| ac.config.lenient_floating)
                    && ctx
                        .entities
                        .iter()
                        .any(|e| solid_entity_supports_feet(e, at, width))))
    }
    /// `ServerGamePacketListenerImpl.forceSendPlayerSupportBlocks`: the blocks just under the
    /// player's box, at the box's four corners a hundred-thousandth below its floor, each once.
    /// A client whose block below went missing without it noticing keeps standing on that block
    /// on the server, so the server tells it what is there (`ClientboundBlockUpdatePacket`, and
    /// the block entity's update tag where it has one, `BlockEntity.getUpdatePacket`). No more
    /// than once every 200 ticks of the connection, so a client that stands on air for good is
    /// not sent four packets four times a second.
    pub(super) fn force_send_player_support_blocks(&mut self, i: usize, ctx: &TickCtx) {
        let tick = self.ticks.saturating_sub(self.guests[i].joined_tick);
        if tick < self.guests[i].support_blocks_sent.saturating_add(200) {
            return;
        }
        {
            let value = tick;
            self.guests
                .update(i, |guest| guest.support_blocks_sent = value);
        }
        let cells = self.support_cells(i, self.guests[i].position);
        self.send_support_cells(self.guests[i].conn, cells.as_slice(), ctx);
    }
    /// ServerGamePacketListenerImpl.tick: the actions handled since the last tick are
    /// acknowledged after the block changes they made were sent, so a client's predicted
    /// blocks settle on the server's states.
    ///
    /// A client that predicted a break dropped the block's block entity with it, and ignores
    /// block entity data until the acknowledgement puts the block back, with a new, empty one.
    /// So a refused break's block entity goes out again here, after the acknowledgement, and its
    /// synced attachments with the next `flush_attachment_sync`. NeoForge's
    /// client asks `onDestroyedByPlayer` itself and never predicts such a break; ours can't.
    pub(in crate::lan) fn send_acknowledgements(&mut self, world: &World) {
        let mut snapshots = Vec::new();
        for g in self.guests.iter().filter(|g| self.here(g)) {
            let sequence = g.ack_up_to.replace(-1);
            if sequence >= 0 {
                g.send(&C::BlockChangedAck(play::BlockChangedAck { sequence }));
            }
            for (level, pos) in g.corrected_blocks.take() {
                if g.placed_in(&level)
                    && let Some(data) = self.corrected_block_entity(g, world, pos)
                {
                    g.send(&data);
                    queue_snapshots(&mut snapshots, g.uuid, [Holder::BlockEntity(pos)]);
                }
            }
        }
        self.attachment_snapshots.append(&mut snapshots);
    }
    /// Acknowledge a block interaction (ClientboundBlockChangedAckPacket).
    /// ServerGamePacketListenerImpl.ackBlockChangesUpTo: sent with the next tick's block
    /// changes (`tick`).
    pub fn ack(&self, conn: u32, sequence: i32) {
        if sequence >= 0
            && let Some(g) = self.guest(conn)
        {
            g.ack_up_to.set(g.ack_up_to.get().max(sequence));
        }
    }
}
