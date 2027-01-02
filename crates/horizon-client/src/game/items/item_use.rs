//! `LivingEntity.startUsingItem` and the use over time of items vanilla's
//! `Item` subclasses don't know: what `Item.getUseDuration` answers, a
//! native mod's own item counted down to its `finishUsingItem`, and the hand
//! pose of a `getUseAnimation` (`native_use_duration`, `native_use_animation`,
//! `native_living_entity_use_item_start`, `native_living_entity_use_item_finish`),
//! and each tick and the release of a use (`native_living_entity_use_item_tick`,
//! `native_on_use_tick`, `native_living_entity_use_item_stop`, `native_release_using`).
use super::{Game, shield::OFFHAND_SLOT};
use horizon_client::{
    first_person::Hand,
    items::{ItemInfo, ItemStack},
    mobs::spear_use,
};
use horizon_core::use_animation::UseAnimation;

thread_local! {
    static IN_USE_ANIMATION_HOOK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

struct UseAnimationGuard;

impl Drop for UseAnimationGuard {
    fn drop(&mut self) {
        IN_USE_ANIMATION_HOOK.with(|flag| flag.set(false));
    }
}

#[derive(Clone, Copy)]
pub(super) enum ItemUseState {
    Spear(horizon_client::spear::UseTiming),
    Other(UseAnimation),
}

impl ItemUseState {
    pub(super) fn animation(self) -> UseAnimation {
        match self {
            Self::Spear(_) => UseAnimation::Spear,
            Self::Other(animation) => animation,
        }
    }
}

/// Resolve USE_EFFECTS through the stack's component patch.
pub(super) fn interact_vibrations(stack: &ItemStack, default: Option<bool>) -> bool {
    if stack.count == 0 {
        return false;
    }
    let Some(data) = stack.data() else {
        return default.unwrap_or(false);
    };
    if data.other("!minecraft:use_effects").is_some() {
        return false;
    }
    data.other("minecraft:use_effects").map_or_else(
        || default.unwrap_or(false),
        |tag| horizon_client::save::number(tag.get("interact_vibrations")).unwrap_or(1) != 0,
    )
}

// The translated ItemStack.shrink(1) is unconditional on the logical server,
// including for instabuild. A hook may have replaced the stack in the meantime.
fn finish_shrink(held: &mut Option<ItemStack>, used: &ItemStack, local: bool) -> Option<ItemStack> {
    if !local || held.as_ref() != Some(used) {
        return None;
    }
    let stack = held.as_mut()?;
    if stack.count > 1 {
        stack.count -= 1;
        None
    } else {
        // Preserve the actual stack's provenance for the destruction ledger.
        held.take()
    }
}

#[test]
fn timed_shrink_only_changes_the_original_server_stack() {
    let used = ItemStack::new("test:token", 2);
    let mut held = Some(used.clone());
    assert!(finish_shrink(&mut held, &used, false).is_none());
    assert_eq!(held.as_ref().unwrap().count, 2);
    assert!(finish_shrink(&mut held, &used, true).is_none());
    assert!(finish_shrink(&mut held, &used, true).is_none());
    let last = held.clone().unwrap();
    assert_eq!(last.count, 1);
    assert!(finish_shrink(&mut held, &last, true) == Some(last));
    assert!(held.is_none());
}

impl Game<'_> {
    /// Resolve an item's animation once for the caller's rendering decision.
    pub(super) fn item_use_animation(&self, stack: &ItemStack) -> UseAnimation {
        self.item_use_state(stack).animation()
    }

    /// Select the animation and its already decoded spear timing together,
    /// before firing the scoped override. No stack view is built per frame.
    pub(super) fn item_use_state(&self, stack: &ItemStack) -> ItemUseState {
        // Ability resolution can itself call a part that reads this stack's animation.
        let guard = (!IN_USE_ANIMATION_HOOK.replace(true)).then(|| UseAnimationGuard);
        let info = self.items().get(&stack.item);
        let kinetic =
            horizon_client::spear::UseTiming::of_stack(stack, info.and_then(|i| i.kinetic_timing));
        let fixed = match &*stack.item {
            "minecraft:crossbow" => Some(UseAnimation::Crossbow),
            "minecraft:trident" => Some(UseAnimation::Trident),
            "minecraft:brush" => Some(UseAnimation::Brush),
            "minecraft:spyglass" => Some(UseAnimation::Spyglass),
            "minecraft:goat_horn" => Some(UseAnimation::TootHorn),
            _ if info.is_some_and(|i| i.is("minecraft:bow")) => Some(UseAnimation::Bow),
            _ if info.is_some_and(|i| i.bundle) => Some(UseAnimation::Bundle),
            _ => None,
        };
        let data = stack.data();
        let mut animation = fixed.unwrap_or_else(|| {
            if let Some(consumable) = self.consumable(stack) {
                return consumable.animation;
            }
            let blocks = data.is_some_and(|d| d.other("minecraft:blocks_attacks").is_some())
                || (data.is_none_or(|d| d.other("!minecraft:blocks_attacks").is_none())
                    && info.is_some_and(|i| i.blocks_attacks.is_some()));
            let can_block = if guard.is_some() {
                self.stack_can_perform(stack, super::item_abilities::ability::SHIELD_BLOCK, blocks)
            } else {
                blocks
            };
            if can_block {
                UseAnimation::Block
            } else if kinetic.is_some() {
                UseAnimation::Spear
            } else {
                UseAnimation::None
            }
        });
        if guard.is_some() {
            if !self.is_logical_server() {
                self.native_use_animation(stack, &mut animation);
            }
            self.native_use_animation_v2(stack, &mut animation);
        }
        // A spear pose needs the effective stack's kinetic data, even when a
        // scoped use_animation override requested it.
        if animation == UseAnimation::Spear {
            return kinetic.map_or(ItemUseState::Other(UseAnimation::None), ItemUseState::Spear);
        }
        ItemUseState::Other(animation)
    }

    /// `LivingEntity.startUsingItem` for the acting player's hand: nothing
    /// when a use runs already or the hand is empty. The use lasts
    /// `getUseDuration` ticks, which mods may change or refuse
    /// (`LivingEntityUseItemEvent.Start`), on both sides as in vanilla. True
    /// when the use started.
    pub(super) fn start_using_item(&mut self) -> bool {
        let Some(stack) = self.held().cloned().filter(|_| self.using.is_none()) else {
            return false;
        };
        let own = self.use_duration(&stack);
        let (mut duration, mut canceled) = (own, false);
        let hand = self.hand;
        self.native_living_entity_use_item_start(&stack, None, hand, &mut duration, &mut canceled);
        let Some(ticks_set) = start_of(own, duration, canceled) else {
            return false;
        };
        self.using = Some((self.held_slot(), 0));
        self.use_duration = duration;
        self.use_start = super::using_item::UseStart {
            ticks_set,
            item: Some(stack.clone()),
        };
        // `LivingEntity.startUsingItem`: a stack carrying a kinetic weapon
        // starts with a new `recentKineticEnemies`, whatever item it patches
        // onto (the spear caller is only its usual carrier).
        let info = self.items().get(&stack.item);
        if stack.carries_component(info, "minecraft:kinetic_weapon") {
            let actor = self.lan_acting;
            self.stabbed.retain(|(who, _), _| *who != actor);
        }
        // `LivingEntity.startUsingItem`: `causeUseVibration(ITEM_INTERACT_START)`
        // when the use effects of the stack ask for interaction vibrations.
        self.use_vibration(&stack, "minecraft:item_interact_start");
        // A new charge hears the crossbow's loading sounds again
        // (`game/items/crossbow.rs`).
        self.crossbow_sounds = [false; 2];
        true
    }
    /// `ItemStack.getUseDuration`: a consumable's time, 72000 for what is
    /// held until let go, the fixed times of brushes, bundles, spyglasses and
    /// goat horns, 0 for the rest, then a mod's answer. A `consumable` or
    /// `blocks_attacks` the server's patch adds counts as the item's own
    /// (`Item.getUseDuration` reads the stack's components).
    pub(in crate::game) fn use_duration(&self, stack: &ItemStack) -> i32 {
        let info = self.items().get(&stack.item);
        let (patched_ticks, patched_blocks) = horizon_client::item_sync::patched_use(stack);
        let mut duration = match &*stack.item {
            "minecraft:crossbow" | "minecraft:trident" => 72_000,
            _ if info.is_some_and(|i| i.is("minecraft:bow")) => 72_000,
            "minecraft:spyglass" => 1200,
            "minecraft:brush" => 200,
            _ if info.is_some_and(|i| i.bundle) => 200,
            "minecraft:ender_eye" => 0,
            "minecraft:goat_horn" => self.native_item_instrument_duration(stack),
            _ => {
                if let Some(ticks) = patched_ticks {
                    ticks
                } else if let Some(consumable) = self.consumable(stack) {
                    consumable.ticks()
                } else if patched_blocks
                    || self.stack_carries_blocks_attacks(stack, info)
                    || stack.carries_component(info, "minecraft:kinetic_weapon")
                {
                    72_000
                } else {
                    info.and_then(|i| i.shrink_after_ticks)
                        .map_or(0, |n| i32::from(n.get()))
                }
            }
        };
        self.native_use_duration(stack, &mut duration);
        duration
    }
    /// Whether `stack` is a mod's item that only a mod uses over time: no
    /// `consumable`, `blocks_attacks` or kinetic weapon of vanilla's own, and
    /// a `native_use_duration` above 0. Its use is its own `Item.use`.
    pub(super) fn mod_use(&self, stack: &ItemStack) -> bool {
        let info = self.items().get(&stack.item);
        !stack.item.starts_with("minecraft:")
            && !info.is_some_and(|i| i.is("minecraft:bow"))
            && info.is_some()
            && self.consumable(stack).is_none()
            && !self.stack_carries_blocks_attacks(stack, info)
            && !stack.carries_component(info, "minecraft:kinetic_weapon")
            && self.use_duration(stack) > 0
    }
    /// A right click with a `mod_use` item: `startUsingItem` (CONSUME).
    pub(super) fn start_mod_use(&mut self, stack: &ItemStack) -> bool {
        if !self.mod_use(stack) {
            return false;
        }
        self.start_using_item();
        true
    }
    /// `LivingEntity.updateUsingItem` for a `mod_use` item used `ticks` so far:
    /// `completeUsingItem` once its duration ran out.
    pub(super) fn tick_mod_use(&mut self, slot: usize, ticks: u32, stack: &ItemStack) {
        if !self.item_on_use_tick(stack, ticks) {
            return;
        }
        if let Some(ticks) = count_down(ticks, self.use_duration) {
            self.using = Some((slot, ticks));
            return;
        }
        let Some(info) = self.items().get(&stack.item).cloned() else {
            self.using = None;
            return;
        };
        self.complete_using_item(slot, stack, &info);
    }
    /// `ServerPlayer.completeUsingItem` of `stack` in `slot`: the client is
    /// told, `ItemStack.finishUsingItem` (a consumable is eaten, a potion
    /// drunk, a spyglass lowered, anything else given back) with its use
    /// cooldown, then `LivingEntityUseItemEvent.Finish`.
    pub(super) fn complete_using_item(&mut self, slot: usize, stack: &ItemStack, info: &ItemInfo) {
        let hand = self.hand;
        // a potion is drunk (no last tick of its own: a mod's tick ran it out).
        if self.finish_drinking(slot, stack) {
            self.use_start = Default::default();
            self.use_item_finished(stack);
            self.use_vibration(stack, "minecraft:item_interact_finish");
            self.stopped_using(stack, None, hand, 0);
            return;
        }
        self.using = None;
        self.use_start = Default::default();
        self.send_use_item_complete();
        self.apply_use_cooldown(stack);
        if let Some(consumable) = self.consumable(stack) {
            self.finish_consuming(info, &consumable, stack);
        } else if &*stack.item == "minecraft:spyglass" {
            self.stop_spyglass();
        } else if info.shrink_after_ticks.is_some() && slot == self.held_slot() {
            let local = self.remote.is_none();
            if let Some(gone) = finish_shrink(self.held_mut(), stack, local)
                && self.provenance_player_destruction_on()
            {
                self.provenance_record_gone(
                    self.provenance_hand_slot(),
                    gone,
                    horizon_core::provenance::Destroy::Used,
                );
            }
        }
        self.use_item_finished(stack);
        // `LivingEntity.completeUsingItem` ends with `stopUsingItem`.
        self.use_vibration(stack, "minecraft:item_interact_finish");
        self.stopped_using(stack, None, hand, 0);
    }
    /// `LivingEntityUseItemEvent.Finish` after `finishUsingItem` of `stack`
    /// (no ticks left): the hand holds what a mod made the result.
    pub(super) fn use_item_finished(&mut self, stack: &ItemStack) {
        let mut result = self.held().cloned();
        let before = result.clone();
        let hand = self.hand;
        self.native_living_entity_use_item_finish(stack, None, hand, 0, &mut result);
        if result != before {
            *self.held_mut() = result.filter(|s| s.count > 0);
        }
    }
    /// `LivingEntityUseItemEvent.Finish` on a server's client, whose
    /// `completeUsingItem` (`handleEntityEvent(9)`) ran for `stack` in `slot`.
    /// `ItemStack.finishUsingItem` runs first, as on the client: the use
    /// cooldown, then the hand holds `finish_result`. A mod's result is put in
    /// the slot; the server's inventory update replaces either. Finishing a use
    /// sends no creative packet in vanilla (its inventory-slot edits go out
    /// through the open creative screen's `CreativeInventoryListener`), so the
    /// slot counts as synced for this client's creative sync.
    pub(super) fn remote_use_item_finished(
        &mut self,
        slot: usize,
        stack: &ItemStack,
        info: &ItemInfo,
    ) {
        self.apply_use_cooldown(stack);
        let mut result = self.finish_result(stack, info);
        let hand = hand_of(Some((slot, 0))).unwrap_or(self.hand);
        self.native_living_entity_use_item_finish(stack, None, hand, 0, &mut result);
        let before = self.creative_stacks();
        *self.stack_in_mut(slot) = result.filter(|s| s.count > 0);
        self.remote_synced_since(&before);
        self.stopped_using(stack, None, hand, 0);
    }
    /// What `Item.finishUsingItem` leaves in the hand on a server's client: a
    /// stack that is not a consumable stays as it is (a spyglass); a
    /// consumable loses one (`ItemStack.consume`), and once that empties the
    /// hand, its `use_remainder` takes the hand
    /// (`UseRemainder.convertIntoRemainder`). Neither in creative mode. A
    /// remainder of a stack that is not emptied goes to the inventory on the
    /// server and arrives with its inventory update.
    pub(super) fn finish_result(&self, stack: &ItemStack, info: &ItemInfo) -> Option<ItemStack> {
        finish_remaining(
            stack,
            info.use_remainder.clone(),
            self.creative,
            self.consumable(stack).is_some(),
        )
    }
    /// `LivingEntityUseItemEvent.Tick` for `stack` in use `ticks` so far, as
    /// `updatingUsingItem` starts: a mod may change the ticks left, which
    /// moves the end. False when it ran the use out (`tick_ran_out`): the
    /// item's tick and countdown are skipped.
    pub(super) fn use_item_ticked(&mut self, stack: &ItemStack, ticks: u32) -> bool {
        let before = ticks_left(self.use_duration, ticks);
        let (mut remaining, mut canceled) = (before, false);
        let hand = self.used_hand().unwrap_or(self.hand);
        self.native_living_entity_use_item_tick(stack, None, hand, &mut remaining, &mut canceled);
        let (left, set) = tick_left(before, remaining, canceled, self.use_start.ticks_set);
        self.use_start.ticks_set = set;
        self.use_duration = duration_leaving(ticks, left);
        left > 0 || !set
    }
    /// A mod's `Item.onUseTick` of `stack` used `ticks`, while ticks are left.
    /// False when that mod released the use, which then has nothing left to run.
    pub(super) fn item_on_use_tick(&mut self, stack: &ItemStack, ticks: u32) -> bool {
        let using = self.using;
        let remaining = ticks_left(self.use_duration, ticks);
        if remaining > 0 {
            self.native_on_use_tick(stack, None, remaining);
        }
        self.using == using
    }
    /// How long `stack`, used `ticks`, counts as held: `getUseDuration` less
    /// the ticks left (`BowItem.releaseUsing`, `CrossbowItem.onUseTick`,
    /// `TridentItem.releaseUsing`), `ticks` unless a mod's Start or Tick
    /// moved the ticks left.
    pub(super) fn ticks_held(&self, stack: &ItemStack, ticks: u32) -> u32 {
        held(
            self.use_duration(stack),
            ticks_left(self.use_duration, ticks),
        )
    }
    /// `LivingEntityUseItemEvent.Stop` as `releaseUsingItem` lets go of
    /// `stack` used `ticks`: false when a mod skips its `releaseUsing`.
    pub(super) fn use_item_stopped(&mut self, stack: &ItemStack, ticks: u32) -> bool {
        let mut canceled = false;
        let remaining = ticks_left(self.use_duration, ticks);
        let hand = self.hand;
        self.native_living_entity_use_item_stop(stack, None, hand, remaining, &mut canceled);
        !canceled
    }
    /// A mod's `Item.releaseUsing` of `stack` used `ticks`: when it says it
    /// was used, `ItemStack.releaseUsing` applies the use cooldown.
    pub(super) fn mod_release_using(&mut self, stack: &ItemStack, ticks: u32) {
        let mut used = false;
        let remaining = ticks_left(self.use_duration, ticks);
        self.native_release_using(stack, None, remaining, &mut used);
        if used {
            self.apply_use_cooldown(stack);
        }
    }
    /// Whether a use in `slot` lost its item: switching hotbar slots only ends
    /// a main-hand use.
    pub(super) fn use_hand_changed(&self, slot: usize) -> bool {
        slot != self.selected && slot != OFFHAND_SLOT
    }
    /// `LivingEntity.releaseUsingItem` of the acting player, the hand of the
    /// item in use acting: the use is over before any hook runs, so a mod
    /// that releases again from one finds nothing. False when none runs.
    pub(super) fn release_using_item(&mut self) -> bool {
        let Some(hand) = self.used_hand() else {
            return false;
        };
        self.with_hand(hand, |game| {
            let Some((slot, ticks)) = game.using.take() else {
                return false;
            };
            let Some(stack) = game.stack_in(slot).cloned() else {
                game.use_start.item = None;
                return true;
            };
            if game.quarantine_holds(&stack) {
                let time_left = ticks_left(game.use_duration, ticks);
                game.finish_stop_using_item(&stack, hand, time_left);
                return false;
            }
            // `releaseUsing` only for the same item; `stopUsingItem` always,
            // from the stack the use began with.
            let (stack, hand_changed) = match game.use_start.item.take() {
                Some(item) if item.item != stack.item => (item, true),
                _ => (stack, game.use_hand_changed(slot)),
            };
            let player = (!mod_api::__private::mods().is_empty()).then(|| {
                let name = game.acting_player_name().to_owned();
                (game.native_acting_id(), name)
            });
            if let Some((uuid, name)) = &player
                && !hand_changed
                && game
                    .items()
                    .get(&stack.item)
                    .is_some_and(|i| i.is("minecraft:bow"))
                && let Some(arrow) = game
                    .projectile_slot(&stack.item)
                    .and_then(|slot| game.stack_in(slot).map(|s| s.item.clone()))
            {
                game.native_player_ready_arrow(*uuid, name, &arrow);
            }
            game.release_used_item(slot, &stack, ticks, hand_changed);
            if let Some((uuid, name)) = &player {
                game.native_player_stop_using_item(*uuid, name);
            }
            true
        })
    }
    /// The stack in the hand of mob `id`.
    pub(in crate::game) fn mob_hand_stack(&self, id: u32, off_hand: bool) -> Option<ItemStack> {
        use horizon_items::equipment::{MAINHAND, OFFHAND};
        let slot = if off_hand { OFFHAND } else { MAINHAND };
        let mob = self.mobs.iter().find(|m| m.id == id)?;
        mob.extra.slot_stack(slot).cloned()
    }
    /// `ItemStack.causeUseVibration` for `stack` used by mob `id`.
    pub(in crate::game) fn mob_use_vibration(
        &mut self,
        id: u32,
        stack: &ItemStack,
        event: &'static str,
    ) {
        if !self.use_vibrates(stack) {
            return;
        }
        let Some(p) = self.mobs.iter().find(|m| m.id == id).map(|m| m.position) else {
            return;
        };
        let ctx = self.mob_context(id, None);
        self.post_game_event(event, [p.x, p.y, p.z], ctx);
    }
    /// `LivingEntity.startUsingItem` of mob `id`, `native_living_entity_use_item_start`
    /// as for a player. True when the use started. A mob's use is its
    /// `using_item` counter: its goals run that, and nothing counts a use down
    /// to `finishUsingItem` for it.
    pub(super) fn start_mob_using_item(&mut self, id: u32, hand: Hand) -> bool {
        let off_hand = hand == Hand::Off;
        let free = |m: &horizon_client::mobs::Mob| {
            !spear_use::is_using_item(m) && !spear_use::counts_own_timer(m)
        };
        if !self.mobs.iter().any(|m| m.id == id && free(m)) {
            return false;
        }
        let Some(stack) = self.mob_hand_stack(id, off_hand) else {
            return false;
        };
        let own = self.use_duration(&stack);
        let (mut duration, mut canceled) = (own, false);
        let entity = Some(id as i32);
        self.native_living_entity_use_item_start(
            &stack,
            entity,
            hand,
            &mut duration,
            &mut canceled,
        );
        if start_of(own, duration, canceled).is_none() {
            return false;
        }
        // The hook may have changed the mob: the same checks again.
        let started = self
            .mobs
            .iter_mut()
            .find(|m| m.id == id)
            .is_some_and(|m| free(m) && spear_use::start_using_item(m, off_hand));
        if started {
            self.mob_use_vibration(id, &stack, "minecraft:item_interact_start");
        }
        started
    }
    /// `LivingEntity.getUseItemRemainingTicks` of mob `id`: the use's duration
    /// less the ticks its counter has run, 0 when it uses nothing (an admiring
    /// piglin and a drinking witch use none). None for a mob that is gone.
    pub(super) fn mob_item_use_remaining(&self, id: u32) -> Option<i32> {
        let mob = self.mobs.iter().find(|m| m.id == id)?;
        if !spear_use::is_using_item(mob) {
            return Some(0);
        }
        let stack = self.mob_hand_stack(id, mob.extra.using_off_hand);
        Some(stack.map_or(0, |stack| {
            ticks_left(
                self.use_duration(&stack),
                mob.extra.using_item.unsigned_abs() - 1,
            )
        }))
    }
    /// `LivingEntity.useItemRemaining` of mob `id` set to `remaining`: its use
    /// counter moves to where that many ticks are left. A mob's use never
    /// runs out, so nothing else changes. False when it uses nothing.
    pub(super) fn mob_set_item_use_remaining(&mut self, id: u32, remaining: i32) -> bool {
        let Some(mob) = self.mobs.iter().find(|m| m.id == id) else {
            return false;
        };
        if !spear_use::is_using_item(mob) {
            return false;
        }
        let Some(stack) = self.mob_hand_stack(id, mob.extra.using_off_hand) else {
            return false;
        };
        let counter = use_counter_leaving(self.use_duration(&stack), remaining);
        if let Some(mob) = self.mobs.iter_mut().find(|m| m.id == id) {
            mob.extra.using_item = counter;
        }
        true
    }
    /// `LivingEntity.releaseUsingItem` of mob `id`: a mod's `Stop` and
    /// `Item.releaseUsing`, the use over before them as for a player. A bow's
    /// and a trident's own release ask for a player, and a use cooldown too
    /// (`UseCooldown.apply`). False when no use runs.
    pub(super) fn release_mob_using_item(&mut self, id: u32) -> bool {
        let Some(mob) = self.mobs.iter_mut().find(|m| m.id == id) else {
            return false;
        };
        if !spear_use::is_using_item(mob) {
            return false;
        }
        let off_hand = mob.extra.using_off_hand;
        let ticks = mob.extra.using_item.unsigned_abs() - 1;
        spear_use::stop_using_item(mob);
        let Some(stack) = self.mob_hand_stack(id, off_hand) else {
            return true;
        };
        let remaining = ticks_left(self.use_duration(&stack), ticks);
        let hand = if off_hand { Hand::Off } else { Hand::Main };
        let entity = Some(id as i32);
        let mut canceled = false;
        self.native_living_entity_use_item_stop(&stack, entity, hand, remaining, &mut canceled);
        if !canceled {
            self.native_release_using(&stack, entity, remaining, &mut false);
        }
        self.mob_use_vibration(id, &stack, "minecraft:item_interact_finish");
        self.stopped_using(&stack, entity, hand, remaining);
        true
    }
    /// The resident player whose eating eligibility `can_eat_with_player` asks about: the
    /// logged-in local player on a client, or the acting guest/fake player (or
    /// integrated server host outside a guest turn) on a server. Returns `None`
    /// without a resident body, usable identity, or open lifecycle epoch.
    pub(super) fn can_eat_player(&self) -> Option<mod_api::PlayerRef> {
        self.player.as_ref()?;
        if !self.is_logical_server() {
            return self.local_player();
        }
        let epoch = self.native_lifecycle.epoch()?;
        let (uuid, id) = self.server_body_identity()?;
        Some(mod_api::__private::game::player_ref(
            mod_api::EntityRef::new(epoch, id),
            uuid,
        ))
    }

    /// `Player.canEat(canAlwaysEat)` for `stack`, food that is eaten only
    /// when hungry, then a mod's answer.
    pub(in crate::game) fn can_eat(&self, stack: Option<&ItemStack>, can_always_eat: bool) -> bool {
        let vanilla = can_always_eat
            || self.creative
            || self
                .player
                .as_ref()
                .is_some_and(|p| p.health.food.food < 20);
        let mut answer = None;
        self.native_can_eat_v2(stack, vanilla, &mut answer);
        if answer.is_none() {
            self.native_can_eat(stack.or_else(|| self.held()), vanilla, &mut answer);
        }
        let current = answer.unwrap_or(vanilla);
        // Without a resident eater the legacy answer still stands.
        if mod_api::__private::listened(mod_api::HookId::CanEatWithPlayer)
            && let Some(player) = self.can_eat_player()
        {
            let mut with_player = None;
            self.native_can_eat_with_player(
                player,
                stack.or_else(|| self.held()),
                current,
                &mut with_player,
            );
            if let Some(answer) = with_player {
                return answer;
            }
        }
        current
    }
}

/// The ticks left after a mod's `Tick`, a cancel leaving -1, and
/// whether a mod ever set this use's: once one did, the use goes on only
/// while some are left, else it ran out. A use no mod touched goes on as
/// vanilla's own do (an eye of ender's has none from the start).
fn tick_left(before: i32, remaining: i32, canceled: bool, set: bool) -> (i32, bool) {
    let left = if canceled { -1 } else { remaining };
    (left, set || canceled || remaining != before)
}

/// What `releaseUsingItem` runs of a release: the item's own and a mod's
/// `releaseUsing` (not when a mod's `Stop` canceled, nor when the hand
/// changed item, which stops the use without one), and the spyglass's
/// sound (not when canceled).
pub(super) fn release_parts(canceled: bool, hand_changed: bool) -> (bool, bool) {
    (!canceled && !hand_changed, !canceled)
}

pub(super) fn bow_release_power(has_ammo: bool, charge: i32, canceled: bool) -> Option<f32> {
    if canceled || charge < 0 || !has_ammo {
        return None;
    }
    let f = charge as f32 / 20.0;
    let power = ((f * f + f * 2.0) / 3.0).min(1.0);
    (power >= 0.1).then_some(power)
}

/// `useItemRemaining` of a use of `duration` ticks, `ticks` old.
pub(super) fn ticks_left(duration: i32, ticks: u32) -> i32 {
    duration.saturating_sub_unsigned(ticks)
}

/// `LivingEntity.getUsedItemHand` of the use `using` (its slot and ticks so
/// far), none when nothing is in use.
pub(super) fn hand_of(using: Option<(usize, u32)>) -> Option<Hand> {
    using.map(|(slot, _)| {
        if slot == OFFHAND_SLOT {
            Hand::Off
        } else {
            Hand::Main
        }
    })
}

/// `LivingEntity.useItemRemaining` of the use `using` (its slot and ticks so
/// far) of `duration` ticks, 0 when nothing is in use.
pub(super) fn remaining_of(using: Option<(usize, u32)>, duration: i32) -> i32 {
    using.map_or(0, |(_, ticks)| ticks_left(duration, ticks))
}

/// Sets `useItemRemaining` of the use `using` by moving its `duration`, as a
/// mod's tick does; false when nothing is in use.
pub(super) fn set_remaining(
    using: Option<(usize, u32)>,
    duration: &mut i32,
    remaining: i32,
) -> bool {
    let Some((_, ticks)) = using else {
        return false;
    };
    *duration = duration_leaving(ticks, remaining);
    true
}

/// `getUseDuration(stack) - remainingTime` of a use of `own` ticks with
/// `remaining` left, none below 0.
fn held(own: i32, remaining: i32) -> u32 {
    u32::try_from(i64::from(own) - i64::from(remaining)).unwrap_or(0)
}

/// The duration that leaves `remaining` ticks of a use `ticks` old, as a
/// mod's `Tick` set them.
pub(super) fn duration_leaving(ticks: u32, remaining: i32) -> i32 {
    remaining.saturating_add_unsigned(ticks)
}

/// The use counter of a mob (1 on the tick its use starts) that leaves
/// `remaining` ticks of a use of `own`, none past the use's whole duration.
fn use_counter_leaving(own: i32, remaining: i32) -> i32 {
    i32::try_from(held(own, remaining).saturating_add(1)).unwrap_or(i32::MAX)
}

/// What a `Start` left of a use of `own` ticks: None refused (a cancel, or
/// a time below 0), else whether a
/// mod set the ticks left to none. Such a use runs out on its first tick
/// (`tick_left`), while
/// an item's own 0 (an eye of ender) is held until let go, as vanilla's.
fn start_of(own: i32, duration: i32, canceled: bool) -> Option<bool> {
    (!canceled && duration >= 0).then_some(duration == 0 && own != 0)
}

/// `Consumable.startConsuming`: a time of 0 or less is no use, the item is
/// consumed at once (`onConsume`).
pub(super) fn consumes_at_once(consume_ticks: i32) -> bool {
    consume_ticks <= 0
}

/// `updateUsingItem`'s `--useItemRemaining == 0` for a use `ticks` old of
/// `duration` ticks: the ticks used after this one, none on the tick it runs
/// out. A time of 0 or less, or one a mod cut below what was used, never
/// does: the use lasts until let go.
pub(super) fn count_down(ticks: u32, duration: i32) -> Option<u32> {
    let ticks = ticks + 1;
    (i64::from(duration) - i64::from(ticks) != 0).then_some(ticks)
}

/// The first person pose of a hand using an item of `animation`
/// (`ItemInHandRenderer.renderArmWithItem`'s switch), for an item of no
/// pose of its own.
pub(super) fn use_pose(
    animation: UseAnimation,
    remaining: f32,
    duration: f32,
    partial: f32,
) -> horizon_client::first_person::ItemPose {
    use horizon_client::first_person::ItemPose;
    let ticks_used = duration - (remaining - partial + 1.0);
    match animation {
        UseAnimation::Eat | UseAnimation::Drink => ItemPose::Eat {
            remaining,
            duration,
            partial,
        },
        UseAnimation::Bow => ItemPose::Bow { ticks_used },
        UseAnimation::Trident => ItemPose::Trident { ticks_used },
        UseAnimation::Brush => ItemPose::Brush { remaining, partial },
        _ => ItemPose::Using,
    }
}

/// `use_pose`, but BLOCK turns a sword (or any `blocks_attacks` item) across
/// the body; a `ShieldItem` (`shield`) leaves it as it is.
pub(super) fn held_use_pose(
    animation: UseAnimation,
    shield: bool,
    remaining: f32,
    duration: f32,
    partial: f32,
) -> horizon_client::first_person::ItemPose {
    if animation == UseAnimation::Block && !shield {
        return horizon_client::first_person::ItemPose::Block;
    }
    use_pose(animation, remaining, duration, partial)
}

#[cfg(test)]
#[path = "item_use/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "item_use/interact_vibration_tests.rs"]
pub(super) mod interact_vibration_tests;

/// What `Item.finishUsingItem` leaves in the hand: a stack that is not a
/// consumable stays as it is; a consumable loses one, and once that empties
/// the hand the stack's own `use_remainder` takes it (else `default`, the
/// item's). Neither in creative mode.
fn finish_remaining(
    stack: &ItemStack,
    default: Option<String>,
    creative: bool,
    consumable: bool,
) -> Option<ItemStack> {
    if creative || !consumable {
        return Some(stack.clone());
    }
    let mut left = stack.clone();
    left.count = left.count.saturating_sub(1);
    if left.count > 0 {
        return Some(left);
    }
    horizon_client::item_sync::use_remainder(stack, default)
}

#[cfg(test)]
#[path = "item_use/finish_remainder_tests.rs"]
mod finish_remainder_tests;
