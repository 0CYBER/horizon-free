//! Retry the head payload from the physical receiver's existing maintenance turn.
use super::*;

impl PlayConn {
    pub(super) fn payload_tick(&mut self, now: Instant) -> Option<Vec<u8>> {
        if self
            .payload_transport
            .connection
            .as_ref()
            .is_some_and(|connection| connection.payloads_pending())
        {
            let endpoint = crate::raw_payloads::Endpoint::server(self.payload_sender.clone());
            crate::raw_payloads::dispatch_pending(
                &endpoint,
                &crate::raw_payloads::MainQueue::Server {
                    events: self.shared.events.clone(),
                    endpoint: endpoint.clone(),
                    conn: Some(self.conn),
                },
            );
        }
        // ServerCommonPacketListenerImpl.keepConnectionAlive: `!isSingleplayerOwner()` comes
        // first, so the integrated server's own player is never sent a keep-alive.
        if self.payload_transport.closed()
            || self.is_owner()
            || self.sent_at.is_some()
            || now < self.next_keep_alive
        {
            return None;
        }
        let id = i64::try_from(self.watch.start.elapsed().as_millis()).unwrap_or(0);
        self.sent_at = Some((id, now));
        self.next_keep_alive = now + KEEP_ALIVE_EVERY;
        Some(play::Clientbound::KeepAlive(cfg::KeepAlive { id }).encode())
    }
}

impl PlayerSender {
    /// Prepare a whole encoded packet without publishing it. The channel is diagnostic only;
    /// its wire identifier must already be included in `body`.
    pub fn prepare_payload(
        &self,
        body: Vec<u8>,
        id: &PayloadId,
    ) -> Result<PreparedPayload, PayloadSendError> {
        let To::Pool(outbox, _) = &self.to else {
            return Err(PayloadSendError::Disconnected);
        };
        if !outbox.alive() {
            return Err(PayloadSendError::Disconnected);
        }
        let bytes = self
            .framing
            .contents_owned(body)
            .map_err(|e| match e.frame_limit() {
                Some(d) => PayloadSendError::FrameTooLarge {
                    id: id.clone(),
                    stage: match d.stage {
                        horizon_protocol::frame::FrameSize::Encoded => PayloadFrameStage::Encoded,
                        horizon_protocol::frame::FrameSize::Uncompressed => {
                            PayloadFrameStage::Uncompressed
                        }
                    },
                    size: d.size as u64,
                    limit: d.limit as u64,
                },
                None => PayloadSendError::EncodeFailed(e.to_string()),
            })?;
        // Bookkeeping for PreparedPayload and the transaction's deferred journal record,
        // including geometric journal growth (records are at most 256 bytes). This is
        // retained-memory accounting, not a packet count or application-body cap.
        let cost = io_pool::charge(bytes.capacity()).saturating_add(512);
        if !self.reserve(cost) {
            return Err(PayloadSendError::Backpressure);
        }
        Ok(PreparedPayload {
            sender: self.clone(),
            bytes: Some(bytes),
            cost,
        })
    }
    /// Prepare a whole clientbound play bundle (`[BundleDelimiter, entries..., BundleDelimiter]`)
    /// under one atomic budget reservation. Dropping the returned [`PreparedBundle`] refunds the
    /// entire reservation; publishing pushes all packets under one outbox lock.
    pub fn prepare_bundle(
        &self,
        entries: Vec<(Vec<u8>, PayloadId)>,
    ) -> Result<PreparedBundle, PayloadSendError> {
        let To::Pool(outbox, _) = &self.to else {
            return Err(PayloadSendError::Disconnected);
        };
        if !outbox.alive() {
            return Err(PayloadSendError::Disconnected);
        }
        let frame_error = |e: horizon_protocol::Error, id: &PayloadId| match e.frame_limit() {
            Some(d) => PayloadSendError::FrameTooLarge {
                id: id.clone(),
                stage: match d.stage {
                    horizon_protocol::frame::FrameSize::Encoded => PayloadFrameStage::Encoded,
                    horizon_protocol::frame::FrameSize::Uncompressed => {
                        PayloadFrameStage::Uncompressed
                    }
                },
                size: d.size as u64,
                limit: d.limit as u64,
            },
            None => PayloadSendError::EncodeFailed(e.to_string()),
        };
        let delimiter_id = PayloadId(String::new());
        let delimiter_body = self
            .body_for_client(
                horizon_protocol::State::Play,
                play::Clientbound::BundleDelimiter(Empty).encode(),
            )
            .ok_or_else(|| PayloadSendError::WrongProtocol(delimiter_id.clone()))?;
        let open_delimiter = self
            .framing
            .contents_owned(delimiter_body)
            .map_err(|e| frame_error(e, &delimiter_id))?;
        let close_delimiter = open_delimiter.clone();

        let mut packets = Vec::with_capacity(entries.len() + 2);
        // Bookkeeping for PreparedBundle and its deferred journal record goes on the opening
        // delimiter so total_cost equals the exact sum of every packet's Queued cost.
        let open_cost = io_pool::charge(open_delimiter.capacity()).saturating_add(512);
        packets.push((open_delimiter, open_cost));
        let mut total_cost = open_cost;

        for (body, id) in entries {
            let bytes = self
                .framing
                .contents_owned(body)
                .map_err(|e| frame_error(e, &id))?;
            let cost = io_pool::charge(bytes.capacity());
            total_cost = total_cost.saturating_add(cost);
            packets.push((bytes, cost));
        }

        let close_cost = io_pool::charge(close_delimiter.capacity());
        total_cost = total_cost.saturating_add(close_cost);
        packets.push((close_delimiter, close_cost));

        if !self.reserve(total_cost) {
            return Err(PayloadSendError::Backpressure);
        }
        Ok(PreparedBundle {
            sender: self.clone(),
            packets: Some(packets),
            total_cost,
        })
    }
}

/// A transaction-owned packet. Dropping it cancels its retained-byte reservation.
pub struct PreparedPayload {
    sender: PlayerSender,
    pub(super) bytes: Option<Vec<u8>>,
    cost: usize,
}
impl PreparedPayload {
    /// Publish exactly the bytes prepared earlier, after the transaction commits.
    pub fn publish(mut self) -> Result<(), PayloadSendError> {
        let To::Pool(outbox, _) = &self.sender.to else {
            unreachable!()
        };
        {
            // Under the late list's lock, which `release_ruled` keeps until staging has ended.
            let mut late = self
                .sender
                .late
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if self.sender.staging() {
                // Packets wait for a ruling: this one waits behind exactly the ones sent before it.
                if !outbox.alive() {
                    return Err(PayloadSendError::Disconnected);
                }
                let bytes = self.bytes.take().expect("prepared bytes");
                let at = self.sender.taken.load(Ordering::Relaxed) + self.sender.held().len();
                late.push(LatePayload {
                    at,
                    body: LatePayloadBody::Single(bytes, self.cost),
                });
                return Ok(());
            }
        }
        self.sender.deliver_held();
        let bytes = self.bytes.take().expect("prepared bytes");
        if outbox.publish(bytes, self.cost) {
            Ok(())
        } else {
            Err(PayloadSendError::Disconnected)
        }
    }
}
impl Drop for PreparedPayload {
    fn drop(&mut self) {
        if self.bytes.is_some() {
            self.sender.pending.fetch_sub(self.cost, Ordering::Relaxed);
        }
    }
}

/// A transaction-owned bundle of clientbound play packets (`[BundleDelimiter, ..., BundleDelimiter]`).
/// Dropping it cancels its combined retained-byte reservation.
pub struct PreparedBundle {
    sender: PlayerSender,
    packets: Option<Vec<(Vec<u8>, usize)>>,
    total_cost: usize,
}
impl PreparedBundle {
    /// Publish every packet of this bundle atomically under one outbox lock.
    pub fn publish(mut self) -> Result<(), PayloadSendError> {
        let To::Pool(outbox, _) = &self.sender.to else {
            unreachable!()
        };
        {
            let mut late = self
                .sender
                .late
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if self.sender.staging() {
                if !outbox.alive() {
                    return Err(PayloadSendError::Disconnected);
                }
                let packets = self.packets.take().expect("prepared bundle");
                let at = self.sender.taken.load(Ordering::Relaxed) + self.sender.held().len();
                late.push(LatePayload {
                    at,
                    body: LatePayloadBody::Bundle(packets),
                });
                return Ok(());
            }
        }
        self.sender.deliver_held();
        let packets = self.packets.take().expect("prepared bundle");
        if outbox.publish_many(packets) {
            Ok(())
        } else {
            Err(PayloadSendError::Disconnected)
        }
    }
}
impl Drop for PreparedBundle {
    fn drop(&mut self) {
        if self.packets.is_some() {
            self.sender
                .pending
                .fetch_sub(self.total_cost, Ordering::Relaxed);
        }
    }
}
