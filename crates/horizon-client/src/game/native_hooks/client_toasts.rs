//! `ToastsClientHost::add_toast`: a client mod's own system toasts, from the
//! call to their slots. The call only queues; the next frame admits them
//! through `toast_add`, so a listener that adds a toast never re-enters it.
use super::*;
use horizon_client::hud::{HudAtlas, HudBatch};
use horizon_client::toasts::SystemToast;
use mod_api::{AddToastError, ModToast};
use std::cell::RefCell;
use std::collections::VecDeque;

/// One mod's toast, waiting or shown.
struct OwnToast {
    /// The mod that added it: a token only names that mod's toasts.
    owner: Option<&'static str>,
    token: Option<String>,
    toast: SystemToast,
    /// `Toast.occupiedSlotCount`, set with its slot.
    span: usize,
}
impl OwnToast {
    /// The slots it holds on screen, as bits.
    fn slots(&self) -> u32 {
        self.toast
            .slot
            .map_or(0, |slot| span_bits(self.span) << slot)
    }
    /// On screen, or its mod is still on.
    fn kept(&self) -> bool {
        let on =
            |id| mod_api::__private::mod_index(id).is_some_and(mod_api::__private::mod_index_on);
        self.toast.slot.is_some() || self.owner.is_none_or(on)
    }
}

fn span_bits(span: usize) -> u32 {
    (1 << span) - 1
}

/// The toasts mods added.
#[derive(Default)]
pub(in crate::game) struct ModToasts {
    /// Accepted since the last frame, not yet through `toast_add`.
    pending: RefCell<Vec<OwnToast>>,
    /// Admitted, in order: shown ones have a slot, the others wait for one.
    queue: VecDeque<OwnToast>,
}

impl ModToasts {
    /// Queue `toast` for the next frame's admission, as the calling mod's.
    pub(super) fn request(&self, toast: ModToast) -> Result<(), AddToastError> {
        let text = horizon_client::api_text::to_engine;
        let title = text(&toast.title)?;
        let description = toast.description.as_ref().map(text).transpose()?;
        let mut system = SystemToast::new(title, description);
        if let Some(ms) = toast.display_time {
            system.set_display_time(f64::from(ms));
        }
        self.pending.borrow_mut().push(OwnToast {
            owner: mod_api::content::crash::current_native_mod(),
            token: toast.token,
            toast: system,
            span: 1,
        });
        Ok(())
    }

    /// `SystemToast.addOrUpdate`: `new` updates its mod's toast with the same
    /// token, or comes back to be added.
    fn update(&mut self, new: OwnToast) -> Option<OwnToast> {
        let same = |old: &&mut OwnToast| {
            new.token.is_some() && old.token == new.token && old.owner == new.owner
        };
        let Some(old) = self.queue.iter_mut().find(same) else {
            return Some(new);
        };
        old.toast.set_display_time(new.toast.display_time());
        old.toast.reset_from(new.toast);
        None
    }

    /// The slots the shown ones hold, as bits.
    pub(in crate::game) fn slots(&self) -> u32 {
        self.queue
            .iter()
            .fold(0, |used, toast| used | toast.slots())
    }

    /// Give waiting toasts the free slots of `used`, in order. One taller than
    /// the screen's slots takes them all, rather than waiting forever. A shown
    /// toast whose replacement grew beyond its free span is re-allocated so it
    /// never overlaps a neighbour.
    pub(super) fn take_slots(&mut self, mut used: u32, atlas: &HudAtlas) {
        used |= self.slots();
        for shown in self.queue.iter_mut() {
            let Some(slot) = shown.toast.slot else {
                continue;
            };
            let span = shown.toast.slot_count(atlas).min(Game::TOAST_SLOTS);
            if span <= shown.span {
                shown.span = span;
                continue;
            }
            let extra = (span_bits(span) & !span_bits(shown.span)) << slot;
            if slot + span <= Game::TOAST_SLOTS && used & extra == 0 {
                shown.span = span;
                used |= extra;
            } else {
                shown.toast.slot = None;
                shown.span = 1;
            }
        }
        for waiting in self.queue.iter_mut().filter(|t| t.toast.slot.is_none()) {
            let span = waiting.toast.slot_count(atlas).min(Game::TOAST_SLOTS);
            let free = |slot: &usize| used & span_bits(span) << slot == 0;
            let Some(slot) = (0..=Game::TOAST_SLOTS - span).find(free) else {
                break;
            };
            waiting.span = span;
            waiting.toast.slot = Some(slot);
            used |= waiting.slots();
        }
    }

    /// Update the shown ones and draw them unless `hidden`; finished ones go.
    /// The first visibility change of the frame, whose sound is to play.
    fn show(
        &mut self,
        multiplier: f64,
        atlas: &HudAtlas,
        batch: &mut HudBatch,
        hidden: bool,
    ) -> Option<bool> {
        let mut sound = None;
        self.queue.retain_mut(|own| {
            let Some(slot) = own.toast.slot else {
                return true;
            };
            let (changed, finished) = own.toast.update(multiplier);
            sound = sound.or(changed);
            if !finished && !hidden {
                own.toast.draw(atlas, batch, 32.0 * slot as f32);
            }
            !finished
        });
        sound
    }
}

#[cfg(test)]
impl ModToasts {
    /// Admit what is pending with no listeners.
    pub(super) fn admit_all(&mut self) {
        for new in self.pending.take() {
            if let Some(new) = self.update(new) {
                self.queue.push_back(new);
            }
        }
    }
    pub(super) fn pending_count(&self) -> usize {
        self.pending.borrow().len()
    }
    pub(super) fn titles(&self) -> Vec<String> {
        self.queue.iter().map(|t| t.toast.title.plain()).collect()
    }
    pub(super) fn display_times(&self) -> Vec<f64> {
        self.queue.iter().map(|t| t.toast.display_time()).collect()
    }
    pub(super) fn shown(&self) -> Vec<Option<usize>> {
        self.queue.iter().map(|t| t.toast.slot).collect()
    }
}

impl Game<'_> {
    pub(in crate::game) fn add_mod_toast(&self, toast: ModToast) -> Result<(), AddToastError> {
        if self.is_logical_server() {
            return Err(AddToastError::Unavailable);
        }
        self.mod_toasts.request(toast)
    }

    /// Admit the toasts mods added since the last frame: a replacement updates
    /// its toast in place, a new one goes through `toast_add`. Those of a mod
    /// turned off meanwhile go, unless on screen.
    fn admit_mod_toasts(&mut self) {
        self.mod_toasts.queue.retain(OwnToast::kept);
        let mut pending = self.mod_toasts.pending.take();
        pending.retain(OwnToast::kept);
        for new in pending {
            let Some(mut new) = self.mod_toasts.update(new) else {
                continue;
            };
            let toast = &mut new.toast;
            if self.add_toast(
                mod_api::ToastKind::Mod,
                &mut toast.title,
                &mut toast.message,
            ) {
                self.mod_toasts.queue.push_back(new);
            }
        }
    }

    /// The mods' toasts over whatever is on screen, the title's own toast
    /// keeping the first slot. F1 keeps them timing out undrawn.
    pub(in crate::game) fn draw_mod_toasts(&mut self, batch: &mut HudBatch) {
        self.admit_mod_toasts();
        let title = self.title.as_ref().is_some_and(|t| t.has_toast());
        let used = self.toast_slots_used() | u32::from(title);
        self.mod_toasts.take_slots(used, &self.gui.atlas);
        let multiplier = f64::from(self.settings.notification_display_time);
        let hidden = self.ui.hide_gui;
        let sound = self
            .mod_toasts
            .show(multiplier, &self.gui.atlas, batch, hidden);
        if let Some(show) = sound {
            let event = if show { "ui.toast.in" } else { "ui.toast.out" };
            self.audio
                .play(&format!("minecraft:{event}"), None, 1.0, 1.0);
        }
    }
}
