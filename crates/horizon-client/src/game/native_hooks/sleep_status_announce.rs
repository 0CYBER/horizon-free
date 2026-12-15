use super::*;

/// The hook points. Each does nothing in Horizon.
impl Game<'_> {
    /// `ServerLevel.announceSleepStatus`: about to send the sleeping-status
    /// action-bar line `line` in level `dimension`. Set `canceled` to suppress
    /// the overlay message, or replace `line`.
    pub(in crate::game) fn native_sleep_status_announce(
        &mut self,
        call: mod_api::__private::SleepStatusAnnounceCall<'_>,
    ) {
        self.fire_sleep_status_announce(call);
    }
}
