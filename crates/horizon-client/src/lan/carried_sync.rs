//! Carried-stack synchronization to a guest (`synchronizeCarriedToRemote`,
//! `sendAllDataToRemote`): what `broadcastChanges` tells the client beyond
//! the slots.
use super::hub::Hub;
use crate::items::ItemStack;
use horizon_protocol::packets::play::{self, Clientbound as C};

impl Hub {
    /// `AbstractContainerMenu.synchronizeCarriedToRemote`, which
    /// `broadcastChanges` runs after the slots and before the data slots:
    /// the carried stack reaches the client whenever it stops being the
    /// one last sent, click or no click.
    pub fn sync_carried(&mut self, i: usize) {
        let carried = self.guests[i].carried.clone();
        if self.guests[i].sent_carried.as_ref() == Some(&carried) {
            return;
        }
        let net = self.stack(&carried);
        self.guests.update(i, |g| {
            g.sent_carried = Some(carried);
            g.send(&C::SetCursorItem(play::SetCursorItem { item: net }));
        });
    }

    /// A full-state send (`sendAllDataToRemote`) that carried `carried` to
    /// the guest on `conn` told it its carried stack:
    /// `AbstractContainerMenu.lastSentCarried` takes it.
    pub fn note_carried_sent(&mut self, conn: u32, carried: &Option<ItemStack>) {
        if let Some(i) = self.guests.iter().position(|g| g.conn == conn) {
            let carried = carried.clone();
            self.guests.update(i, |g| g.sent_carried = Some(carried));
        }
    }
}
