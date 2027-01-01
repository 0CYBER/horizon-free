//! Ordered raw/ordinary receiving turns and physical input ownership.
use super::*;

pub(super) struct PacketDrain {
    pub(super) conns: Vec<u32>,
    pub(super) next: usize,
    pub(super) started: bool,
    lift_tick: u64,
    // Ordinary action deferral survives raw yields until this guest turn ends.
    pub(super) movement_held: bool,
    // A START has gone to the game in this guest turn (`process_inbox`'s hold).
    pub(super) dig_started: bool,
    // A use has gone to the game in this guest turn, so the click's trailing hand uses
    // follow it (`process_inbox`'s hold).
    pub(super) after_use: bool,
    // The hold is a passage crossing's, which a START or a drop behind it must not clear.
    pub(super) crossing_held: bool,
}

impl Hub {
    /// Handle the players in this level's packets (`ServerGamePacketListenerImpl`
    /// for each), before the level's scheduled block ticks so a place landed in
    /// the same tick as a falling block's schedule still sees the support
    /// (arismoko/horizon#4510). `tick_level` then syncs what those packets (and the block ticks)
    /// changed.
    pub fn drain_packets(&mut self, ctx: &mut TickCtx) -> Vec<HostEvent> {
        let mut events = Vec::new();
        self.solids
            .note(&self.config.dimension, &self.entity_colliders, self.ticks);
        self.lids.forget(self.ticks);
        self.geysers.forget(self.ticks);
        // Raw actions can pause the pass. Observe each new tick even on a resumed turn.
        if self
            .packet_drain
            .as_ref()
            .is_none_or(|pass| pass.lift_tick != self.ticks)
        {
            self.note_lifts(&ctx.world.moving_pistons);
        }
        let mut pass = self.packet_drain.take().unwrap_or_else(|| PacketDrain {
            lift_tick: self.ticks,
            conns: self
                .guests
                .iter()
                .filter(|g| self.here(g) || (g.held && self.watches(g)))
                .map(|g| g.conn)
                .collect(),
            next: 0,
            started: false,
            movement_held: false,
            dig_started: false,
            after_use: false,
            crossing_held: false,
        });
        while let Some(&conn) = pass.conns.get(pass.next) {
            let Some(i) = self.guests.iter().position(|g| g.conn == conn) else {
                pass.next += 1;
                pass.started = false;
                pass.movement_held = false;
                pass.dig_started = false;
                pass.after_use = false;
                pass.crossing_held = false;
                continue;
            };
            // A raw root may close the physical endpoint before its Left event
            // reaches the next frozen poll. Do not acknowledge or apply later
            // input in this incarnation while waiting for that notification.
            if self.discard_closed_input(i) {
                self.guests.update(i, |g| g.move_packet_queue.clear());
                pass.next += 1;
                pass.started = false;
                pass.movement_held = false;
                pass.dig_started = false;
                pass.after_use = false;
                pass.crossing_held = false;
                continue;
            }
            if !self.here(&self.guests[i])
                && !(self.guests[i].held && self.watches(&self.guests[i]))
            {
                pass.next += 1;
                pass.started = false;
                pass.movement_held = false;
                pass.dig_started = false;
                pass.after_use = false;
                pass.crossing_held = false;
                continue;
            }
            let frozen = self.guests[i].handover.is_some() || self.guests[i].held;
            if frozen {
                self.keep_acknowledgements(i, &mut events);
            }
            if !self.guests[i].move_packet_queue.is_empty() {
                if frozen || !self.move_packets_listened {
                    self.guests.update(i, |g| g.move_packet_queue.clear());
                } else if !pass.started {
                    // The packets over last tick's budget go ahead of this tick's, in the guest's
                    // own level pass.
                    self.tell_move_packets(i, &mut events);
                }
            }
            if self.process_inbox(
                i,
                ctx,
                &mut events,
                !pass.started,
                &mut pass.movement_held,
                &mut pass.dig_started,
                &mut pass.after_use,
                &mut pass.crossing_held,
            ) {
                pass.started = true;
                pass.lift_tick = self.ticks;
                self.packet_drain = Some(pass);
                return events;
            }
            if !frozen && self.here(&self.guests[i]) {
                self.tick_floating(i, &mut events);
            }
            pass.next += 1;
            pass.started = false;
            pass.movement_held = false;
            pass.dig_started = false;
            pass.after_use = false;
            pass.crossing_held = false;
        }
        events
    }

    /// A raw boundary must finish in Game before continuing this same level pass.
    /// Resuming drains only the frozen inbox turn: no poll, maintenance or world tick.
    pub fn packets_paused(&self) -> bool {
        self.packet_drain.is_some()
    }

    /// A busy guest refused `delivery`: it goes back to the head of its player's inbox, which
    /// goes with them to another region's hub, and their turn ends until the next tick.
    pub fn defer_raw_payload(&mut self, delivery: Box<crate::raw_payloads::Delivery>) {
        let Some(conn) = delivery.conn else {
            self.deferred_payloads.push(*delivery);
            return;
        };
        self.update_guest(conn, |g| {
            g.inbox.push_front(InboxItem::Raw(delivery, None));
        });
        if let Some(pass) = self.packet_drain.as_mut()
            && pass.conns.get(pass.next) == Some(&conn)
        {
            pass.next += 1;
            pass.started = false;
            pass.movement_held = false;
            pass.dig_started = false;
            pass.after_use = false;
            pass.crossing_held = false;
        }
    }

    pub(super) fn begin_payload_poll(&mut self) -> Vec<HostEvent> {
        let mut events = std::mem::take(&mut self.pending_kicks);
        for delivery in self.deferred_payloads.drain(..) {
            events.push(HostEvent::RawPayload(Box::new(delivery)));
        }
        events
    }

    pub(super) fn bind_raw_player(&self, guest: &Guest, entity_id: i32) {
        if let Some(epoch) = self.payload_player_epoch {
            guest
                .sender
                .payload_transport()
                .bind_player(mod_api::__private::game::player_ref(
                    mod_api::EntityRef::new(epoch, entity_id as u32),
                    guest.uuid,
                ));
        }
    }

    pub(super) fn poll_raw_payload(
        &mut self,
        delivery: Box<crate::raw_payloads::Delivery>,
        credit: crate::net::ingress::ReceiveLease<NetEvent>,
        events: &mut Vec<HostEvent>,
        credits: &mut Vec<crate::net::ingress::ReceiveLease<NetEvent>>,
    ) {
        if let Some(conn) = delivery.conn {
            self.update_guest(conn, |g| {
                if g.left_reason.is_empty() {
                    g.inbox.push_back(InboxItem::Raw(delivery, Some(credit)));
                }
            });
        } else {
            events.push(HostEvent::RawPayload(delivery));
            credits.push(credit);
        }
    }
}

impl Hub {
    pub(super) fn discard_closed_input(&mut self, i: usize) -> bool {
        // The I/O owner can also close concurrently between packets.
        if !self.guests[i].left_reason.is_empty()
            || self.guests[i].sender.payload_transport().closed()
        {
            let discarded = self.guests.update(i, |g| {
                (
                    std::mem::take(&mut g.inbox),
                    std::mem::take(&mut g.chat_waits),
                )
            });
            drop(discarded);
            true
        } else {
            false
        }
    }
}

pub(super) fn yield_raw(
    delivery: Box<crate::raw_payloads::Delivery>,
    credit: Option<crate::net::ingress::ReceiveLease<NetEvent>>,
    events: &mut Vec<HostEvent>,
    credits: &mut Vec<crate::net::ingress::ReceiveLease<NetEvent>>,
) -> bool {
    credits.extend(credit);
    if !delivery.incoming.epoch.active() {
        return false;
    }
    events.push(HostEvent::RawPayload(delivery));
    events.push(HostEvent::InputCredits(std::mem::take(credits)));
    true
}
