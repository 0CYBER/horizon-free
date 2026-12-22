//! An item in use, tick by tick (`LivingEntity.startUsingItem`, `updatingUsingItem`,
//! `releaseUsingItem`, `stopUsingItem`): eating and drinking, goat horns, bundles, and the
//! vibrations a use makes.
use super::*;

/// Captured item and whether Start or Tick has overridden the remaining duration.
#[derive(Default)]
pub(super) struct UseStart {
    pub(super) ticks_set: bool,
    pub(super) item: Option<ItemStack>,
}
impl UseStart {
    pub(super) fn of(item: ItemStack) -> Self {
        Self {
            ticks_set: false,
            item: Some(item),
        }
    }
}

#[cfg(test)]
thread_local! {
    /// A test sets this to copy the item's data at the start of every tick of a use, the reference the
    /// in-place read is compared with.
    static USE_EAGER_COPY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl Game<'_> {
    /// `Consumable.startConsuming` for a held consumable: food needs
    /// `Player.canEat` (`Consumable.canConsume`), anything else is always
    /// consumed. The right click is held for `consume_seconds`.
    pub(super) fn start_eating(&mut self, info: &horizon_client::items::ItemInfo) -> bool {
        let Some(stack) = self.held().cloned() else {
            return false;
        };
        let Some(consumable) = self.consumable(&stack) else {
            return false;
        };
        if horizon_client::item_sync::food(&stack, info.food).is_some()
            && (self.player.is_none()
                || !self.can_eat(
                    Some(&stack),
                    horizon_client::item_sync::can_always_eat(&stack, info.can_always_eat),
                ))
        {
            return false;
        }
        // as Consumable.startConsuming does, no time is eaten at once, without a use
        // (the server's eating reaches a client through the inventory).
        if item_use::consumes_at_once(consumable.ticks()) {
            if self.remote.is_none() {
                // the cooldown of ItemStack.use's applyAfterUseComponentSideEffects.
                self.apply_use_cooldown(&stack);
                self.finish_consuming(info, &consumable, &stack);
            }
            return true;
        }
        self.start_using_item();
        true
    }
    /// `InstrumentItem.use` for a goat horn: the player holds it up for the
    /// instrument's `use_duration`, its sound plays at the player
    /// (`SoundSource.RECORDS`, volume `range / 16`), `INSTRUMENT_PLAY` is
    /// posted, the horn wears by the instrument's `durability_damage`, the
    /// used statistic counts and the horn is on cooldown as long.
    /// A horn whose instrument is unknown fails, which still ends the click.
    pub(super) fn use_instrument(&mut self, stack: &ItemStack) {
        let Some(instrument) = self.items().instrument(stack) else {
            return;
        };
        self.start_using_item();
        self.play_player_bound_sound(&instrument.sound, 2, instrument.range / 16.0, 1.0, true);
        self.post_entity_event(
            "minecraft:instrument_play",
            horizon_client::mobs::Who::Player,
        );
        if instrument.durability_damage > 0 {
            self.damage_held_in_slot(instrument.durability_damage as u32, self.acting_hand_slot());
        }
        if instrument.use_duration > 0.0 {
            let group = horizon_client::cooldowns::group(stack, None);
            self.add_cooldown(group, instrument.use_ticks());
        }
        self.award_stat("used", &stack.item, 1);
    }
    pub(super) fn consume_held(&mut self) {
        let gone = if !self.creative && self.provenance_player_destruction_on() {
            self.held().filter(|stack| stack.count == 1).cloned()
        } else {
            None
        };
        self.consume_held_for_transfer();
        if let Some(stack) = gone {
            self.provenance_record_gone(
                self.provenance_hand_slot(),
                stack,
                horizon_core::provenance::Destroy::Used,
            );
        }
    }

    /// The item still exists in a different holder. The turn pass leaves its old home soft.
    pub(super) fn consume_held_for_transfer(&mut self) {
        if self.creative {
            return;
        }
        self.edit_block_use_stack(|cell| {
            if let Some(s) = cell.as_mut() {
                s.count = s.count.saturating_sub(1);
                if s.count == 0 {
                    *cell = None;
                }
            }
        });
    }

    /// [`Self::consume_held`] on a captured slot: a placement callback may have
    /// changed the selected slot after the placement started.
    pub(super) fn consume_slot(&mut self, slot: usize) {
        let gone = if !self.creative && self.provenance_player_destruction_on() {
            self.stack_in(slot)
                .filter(|stack| stack.count == 1)
                .cloned()
        } else {
            None
        };
        self.consume_slot_for_transfer(slot);
        if let Some(stack) = gone {
            self.provenance_record_gone(
                if slot == shield::OFFHAND_SLOT {
                    150
                } else {
                    slot as u16
                },
                stack,
                horizon_core::provenance::Destroy::Used,
            );
        }
    }

    /// [`Self::consume_held_for_transfer`] on a captured slot.
    pub(super) fn consume_slot_for_transfer(&mut self, slot: usize) {
        if self.creative {
            return;
        }
        let cell = self.stack_in_mut(slot);
        if let Some(s) = cell.as_mut() {
            s.count = s.count.saturating_sub(1);
            if s.count == 0 {
                *cell = None;
            }
        }
    }
    pub(super) fn tick_using(&mut self) {
        let Some(hand) = self.used_hand() else {
            return;
        };
        self.with_hand(hand, Self::tick_used_item);
    }
    /// `LivingEntity.updatingUsingItem` for the item in use, its hand acting.
    pub(super) fn tick_used_item(&mut self) {
        let Some((slot, ticks)) = self.using else {
            return;
        };
        // An emptied hand is a used-up stack (`/clear`, a broken shield): its
        // `useItem` is empty too, so the use ends without a vibration. (The
        // drop key stops its use in `drop_held` itself: `split` empties the
        // aliased stack, and `ServerPlayer.drop` stops the use there.)
        let Some(stack) = self.stack_in(slot).cloned() else {
            self.using = None;
            self.use_start = Default::default();
            return;
        };
        if self.quarantine_holds(&stack) {
            self.stop_using_item(&stack);
            return;
        }
        // `isSameItem(getItemInHand(hand), useItem)`: another item stops the use
        // of the stack it began with, without a release. The same item goes on;
        // only the item is compared, so the start's stack is kept as it was.
        if let Some(item) = self.use_start.item.take_if(|item| item.item != stack.item) {
            self.stop_using_item(&item);
            return;
        }
        let hand_changed = self.use_hand_changed(slot);
        if !self.right || hand_changed || self.screen != Screen::Playing {
            self.using = None;
            self.release_used_item(slot, &stack, ticks, hand_changed);
            return;
        }
        // ServerPlayer.updateUsingItem: USING_ITEM every tick of the use.
        self.trigger_using_item(&stack);
        // The item's data is read in place here and copied only where a use finishes or a bundle ticks
        // (`use_info`): a bow, a shield or a meal's tick copied all of it (every string and list of it) each tick.
        let Some(is_bundle) = self.items().get(&stack.item).map(|info| info.bundle) else {
            self.using = None;
            return;
        };
        // A test makes the copy here, as it was made before, to compare the two.
        #[cfg(test)]
        let eager = if USE_EAGER_COPY.get() {
            self.items().get(&stack.item).cloned()
        } else {
            None
        };
        #[cfg(not(test))]
        let eager: Option<horizon_client::items::ItemInfo> = None;
        let going_on = self.use_item_ticked(&stack, ticks);
        // A mod's tick released it: nothing of this use is left to run.
        if self.using != Some((slot, ticks)) {
            return;
        }
        // a mod's tick ran the use out: finished now, or frozen until let go
        // for an item used on release (CrossbowItem.useOnRelease).
        if !going_on {
            if &*stack.item != "minecraft:crossbow" {
                let Some(info) = self.use_info(&stack, &eager) else {
                    self.using = None;
                    return;
                };
                self.complete_using_item(slot, &stack, &info);
            }
            return;
        }
        if self.blocks_attacks(&stack).is_some() {
            // ShieldItem: used for 72000 ticks, i.e. until released.
            if self.item_on_use_tick(&stack, ticks) {
                self.using = Some((slot, ticks + 1));
            }
            return;
        }
        if self.tick_drinking(slot, ticks, &stack) {
            return;
        }
        if self
            .items()
            .get(&stack.item)
            .is_some_and(|i| i.is("minecraft:bow"))
        {
            // `ItemStack.onUseTick` runs for a bow subclass's own handler
            // before the charge ticks on, as for a shield.
            if self.item_on_use_tick(&stack, ticks) {
                self.using = Some((slot, ticks + 1));
            }
            return;
        }
        if &*stack.item == "minecraft:crossbow" {
            self.tick_crossbow(slot, ticks, &stack);
            return;
        }
        // TridentItem and EnderEyeItem: used until released (an eye's
        // getUseDuration 0 never counts down to finishUsingItem).
        if matches!(&*stack.item, "minecraft:trident" | "minecraft:ender_eye") {
            self.using = Some((slot, ticks + 1));
            return;
        }
        // ItemStack.onUseTick: a spear stabs what its speed allows, until released.
        if horizon_client::spear::Kinetic::of(&stack.item).is_some() {
            self.spear_tick(&stack, ticks);
            self.using = Some((slot, ticks + 1));
            return;
        }
        if &*stack.item == "minecraft:spyglass" {
            // SpyglassItem.getUseDuration (1200, as a mod left it), then
            // completeUsingItem: finishUsingItem lowers it, and the finish hook.
            match item_use::count_down(ticks, self.use_duration) {
                Some(ticks) => self.using = Some((slot, ticks)),
                None => match self.use_info(&stack, &eager) {
                    Some(info) => self.complete_using_item(slot, &stack, &info),
                    None => self.using = None,
                },
            }
            return;
        }
        if let Some(duration) = self
            .items()
            .instrument(&stack)
            .map(|i| i.use_ticks().max(0) as u32)
        {
            // InstrumentItem.getUseDuration: held up that long. When it runs
            // out, LivingEntity.stopUsingItem ends the use and causes the
            // interaction vibration; letting go of the button already does.
            if ticks + 1 < duration {
                self.using = Some((slot, ticks + 1));
            } else {
                self.finish_stop_using_item(&stack, self.hand, 0);
            }
            return;
        }
        if &*stack.item == "minecraft:brush" {
            self.tick_brush(&stack, slot, ticks);
            return;
        }
        if is_bundle {
            let Some(info) = self.use_info(&stack, &eager) else {
                self.using = None;
                return;
            };
            self.tick_bundle(slot, ticks, &stack, &info);
            return;
        }
        if self.mod_use(&stack) {
            self.tick_mod_use(slot, ticks, &stack);
            return;
        }
        let Some(consumable) = self.consumable(&stack) else {
            self.using = None;
            return;
        };
        // ItemStack.onUseTick: Consumable.shouldEmitParticlesAndSounds with
        // the remaining ticks before this tick counts them down.
        // the duration is getUseDuration's when the use started, as a mod's
        // Start and Tick left it.
        let remaining = self.use_duration - ticks as i32;
        if consumable.should_emit(remaining) {
            self.emit_consume(&consumable, &stack, 5);
        }
        if !self.item_on_use_tick(&stack, ticks) {
            return;
        }
        match item_use::count_down(ticks, self.use_duration) {
            Some(ticks) => self.using = Some((slot, ticks)),
            None => match self.use_info(&stack, &eager) {
                Some(info) => self.complete_using_item(slot, &stack, &info),
                None => self.using = None,
            },
        }
    }
    /// The data of `stack`'s item for a use's finish or a bundle's tick: the copy `tick_used_item` took at its
    /// start (`eager`, only in a test), else one made now (the item table does not change inside a tick).
    fn use_info<'a>(
        &self,
        stack: &ItemStack,
        eager: &'a Option<horizon_client::items::ItemInfo>,
    ) -> Option<std::borrow::Cow<'a, horizon_client::items::ItemInfo>> {
        match eager {
            Some(info) => Some(std::borrow::Cow::Borrowed(info)),
            None => self
                .items()
                .get(&stack.item)
                .cloned()
                .map(std::borrow::Cow::Owned),
        }
    }
    /// `BundleItem.onUseTick` and `getUseDuration` (200): the first tick and
    /// then every second tick from the 11th on drop one stack out of the
    /// bundle in `slot`; the use ends after 200 ticks.
    pub(super) fn tick_bundle(
        &mut self,
        slot: usize,
        ticks: u32,
        stack: &ItemStack,
        info: &horizon_client::items::ItemInfo,
    ) {
        const USE_DURATION: u32 = 200;
        let remaining = USE_DURATION - ticks.min(USE_DURATION);
        if ticks == 0 || (remaining < USE_DURATION - 10 && remaining.is_multiple_of(2)) {
            self.drop_bundle_content(slot);
        }
        match item_use::count_down(ticks, USE_DURATION as i32) {
            Some(ticks) => self.using = Some((slot, ticks)),
            None => self.complete_using_item(slot, stack, info),
        }
    }
    /// `LivingEntity.releaseUsingItem` (`Item.releaseUsing`) for `stack`,
    /// used for `ticks`, its hand acting: a bow or a trident lets go (not
    /// when its hand changed), a spyglass stops scoping, and a mod's own
    /// release follows. A mod's `Stop` may skip the release. `stopUsingItem`
    /// ends the use after it.
    pub(super) fn release_used_item(
        &mut self,
        slot: usize,
        stack: &ItemStack,
        ticks: u32,
        hand_changed: bool,
    ) {
        let time_left = item_use::ticks_left(self.use_duration, ticks);
        let hand = self.hand;
        let canceled = !hand_changed && !self.use_item_stopped(stack, ticks);
        let (release, spyglass) = item_use::release_parts(canceled, hand_changed);
        match &*stack.item {
            "minecraft:crossbow" if release => {
                self.release_crossbow(stack, self.ticks_held(stack, ticks));
                // `LivingEntity.releaseUsingItem`: a `useOnRelease` item
                // (the crossbow) re-ticks its use once (`updatingUsingItem`)
                // before `stopUsingItem`, so a charge crossing a sound or
                // the loading point on this tick still plays and loads.
                self.tick_crossbow(slot, ticks, stack);
                // The re-tick set the use active again; the use is over
                // before the release hooks run (as `release_using_item`'s
                // `using.take()` leaves it), so a hook that releases again
                // finds nothing instead of recursing on the revived use.
                self.using = None;
            }
            "minecraft:trident" if release => self.release_trident(self.ticks_held(stack, ticks)),
            "minecraft:spyglass" if spyglass => self.stop_spyglass(),
            id if release
                && self
                    .items()
                    .get(id)
                    .is_some_and(|i| i.is("minecraft:bow")) =>
            {
                self.release_bow(stack, self.ticks_held(stack, ticks))
            }
            _ => {}
        }
        if release {
            self.mod_release_using(stack, ticks);
        }
        self.finish_stop_using_item(stack, hand, time_left);
    }
    /// Ends the current use through [`Self::stop_using_item`]. With no stack left in
    /// the use's slot there is nothing to vibrate, but the use still ends.
    pub(super) fn stop_active_item_use(&mut self) {
        // Only an active use stops here: a use that already ended silently
        // (an emptied hand, a broken shield) left `use_start` behind, and
        // stopping from that stale snapshot would notify a use that is
        // already over.
        if self.using.is_none() {
            self.use_start = Default::default();
            return;
        }
        match self.use_start.item.clone().or_else(|| {
            self.using
                .and_then(|(slot, _)| self.stack_in(slot))
                .cloned()
        }) {
            Some(stack) => self.stop_using_item(&stack),
            None => {
                self.using = None;
                self.use_start = Default::default();
            }
        }
    }

    /// A command or a mod puts `stack` in inventory `slot` (`/item replace`, a
    /// mod's slot write). When that slot's item is in use and `stack` isn't the
    /// same item, `useItem` keeps the old stack, so the use stops with its
    /// vibration, even for air: an emptied hand alone reads as used up.
    /// The stop is for the stack the use began with, whatever the slot holds now.
    pub(in crate::game) fn stop_use_replaced(&mut self, slot: usize, stack: Option<&ItemStack>) {
        if !self.using.is_some_and(|(used, _)| used == slot) {
            return;
        }
        let new = stack.map(|s| &s.item);
        if let Some(item) = self.use_start.item.take_if(|item| Some(&item.item) != new) {
            self.stop_using_item(&item);
        } else if self.use_start.item.is_none()
            && self.stack_in(slot).is_some_and(|s| Some(&s.item) != new)
        {
            self.stop_active_item_use();
        }
    }

    /// `LivingEntity.stopUsingItem`: the use of `stack` is over (`useItem` and
    /// its remaining ticks are cleared), and when the use effects of the stack
    /// ask for it, `ItemStack.causeUseVibration` sends an `ITEM_INTERACT_FINISH`
    /// game event from the player, at its feet, followed by `ItemPart::on_stop_using`.
    pub(super) fn stop_using_item(&mut self, stack: &ItemStack) {
        let hand = self.used_hand().unwrap_or(self.hand);
        let time_left = self.using.map_or(0, |(_, ticks)| {
            item_use::ticks_left(self.use_duration, ticks)
        });
        self.finish_stop_using_item(stack, hand, time_left);
    }
    /// Clears the active use state, posts the finish interaction vibration, and
    /// notifies `stack`'s item parts with the captured `hand` and `time_left`.
    pub(super) fn finish_stop_using_item(&mut self, stack: &ItemStack, hand: Hand, time_left: i32) {
        self.using = None;
        self.use_start = Default::default();
        self.use_vibration(stack, "minecraft:item_interact_finish");
        self.stopped_using(stack, None, hand, time_left);
    }
    /// Notifies `stack`'s item parts (`ItemPart::on_stop_using`) once the use
    /// state is cleared, after any release/finish hooks and vibration.
    pub(super) fn stopped_using(
        &mut self,
        stack: &ItemStack,
        entity: Option<i32>,
        hand: Hand,
        time_left: i32,
    ) {
        self.native_on_stop_using(stack, entity, hand, time_left);
    }
    /// `ItemStack.causeUseVibration` for `stack` used by the player: the
    /// `event` game event (`ITEM_INTERACT_START` when the use begins,
    /// `ITEM_INTERACT_FINISH` when it ends) from the player, at its feet, when
    /// the stack's use effects ask for interaction vibrations (the default).
    pub(super) fn use_vibration(&mut self, stack: &ItemStack, event: &'static str) {
        if !self.use_vibrates(stack) {
            return;
        }
        let Some(p) = self.player.as_ref().map(|p| p.position) else {
            return;
        };
        let ctx = self.player_context(None);
        self.post_game_event(event, [p.x, p.y, p.z], ctx);
    }
}

impl Game<'_> {
    /// Whether the use effects of `stack` ask for interaction vibrations.
    pub(super) fn use_vibrates(&self, stack: &ItemStack) -> bool {
        item_use::interact_vibrations(
            stack,
            self.items().get(&stack.item).map(|i| i.interact_vibrations),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::item_use::interact_vibration_tests::with_game;
    use horizon_core::nbt::Tag;

    /// Give `stack` the durability components a horn needs to wear: the 26.3
    /// goat horn item carries no `max_damage`, so only a stack a datapack made
    /// damageable takes `hurtAndBreak` wear.
    fn damageable(stack: &mut ItemStack) {
        let data = stack.data_mut();
        data.set_other("minecraft:max_damage", Some(Tag::Int(64)));
        data.set_other("minecraft:damage", Some(Tag::Int(0)));
        data.explicit_zero_damage = true;
    }

    /// A damageable goat horn carrying an inline `instrument` that wears it by
    /// `durability_damage`.
    fn horn(durability_damage: i32) -> ItemStack {
        let mut stack = ItemStack::new("minecraft:goat_horn", 1);
        damageable(&mut stack);
        stack.data_mut().set_other(
            "minecraft:instrument",
            Some(Tag::compound([
                (
                    "sound_event",
                    Tag::String("minecraft:item.goat_horn.sound.0".into()),
                ),
                ("use_duration", Tag::Float(1.0f32.to_bits())),
                ("range", Tag::Float(64.0f32.to_bits())),
                ("durability_damage", Tag::Int(durability_damage)),
                ("description", Tag::String("Test".into())),
            ])),
        );
        stack
    }

    /// `InstrumentItem.use` hurts the horn by `instrument.durabilityDamage`
    /// after it plays and before its cooldown, every time it plays; the
    /// built-in instruments leave the damage at 0, so a stock goat horn never
    /// wears out from playing.
    #[test]
    #[ignore = "daily"]
    fn a_horn_wears_by_its_instruments_durability_damage() {
        with_game("minecraft:goat_horn", |game| {
            game.creative = false;
            // The built-in ponder horn has no durability_damage.
            let mut stock = game.held().cloned().expect("a held goat horn");
            damageable(&mut stock);
            *game.held_mut() = Some(stock.clone());
            game.use_instrument(&stock);
            assert_eq!(game.held().map(|stack| stack.damage), Some(0));

            // The break the issue predicts: a horn with 1 point left breaks on
            // that use (`hurtAndBreak`'s count 0, through the ordinary break
            // path), and the use still counts its statistic. The wear reads the
            // stack's own damage, so the pre-damage goes to both the field and
            // the component, as the item-data pipeline would leave them.
            let mut fragile = horn(3);
            fragile
                .data_mut()
                .set_other("minecraft:max_damage", Some(Tag::Int(4)));
            fragile.damage = 3;
            fragile
                .data_mut()
                .set_other("minecraft:damage", Some(Tag::Int(3)));

            let horn = horn(3);
            *game.held_mut() = Some(horn.clone());
            let used_before = game.stats.get("used", "minecraft:goat_horn");
            game.use_instrument(&horn);
            assert_eq!(game.held().map(|stack| stack.damage), Some(3));
            game.use_instrument(&horn);
            assert_eq!(game.held().map(|stack| stack.damage), Some(6));
            *game.held_mut() = Some(fragile.clone());
            game.use_instrument(&fragile);
            assert_eq!(game.held(), None, "the horn breaks at 6 of 4");
            assert_eq!(
                game.stats.get("used", "minecraft:goat_horn"),
                used_before + 3
            );
        })
        .expect("prepared resources");
    }

    /// A horn carrying a pack-defined instrument (in the world item table,
    /// not the base resources) starts via `use_instrument` and is held up
    /// for that instrument's `use_duration`: the held-use tick resolves the
    /// instrument against the world table too, so the use does not end on
    /// its first tick.
    #[test]
    #[ignore = "daily"]
    fn a_pack_defined_horn_is_held_up_for_its_use_duration() {
        with_game("minecraft:goat_horn", |game| {
            let mut stack = ItemStack::new("minecraft:goat_horn", 1);
            stack
                .data_mut()
                .set_other("minecraft:instrument", Some(Tag::String("test:horn".into())));
            assert!(
                game.res.items().instrument(&stack).is_none(),
                "the base table has no test:horn instrument"
            );
            let mut items = game.items().clone();
            items.instruments.insert(
                "test:horn".to_owned(),
                horizon_client::items::Instrument {
                    sound: "test:horn_sound".to_owned(),
                    use_duration: 1.0,
                    range: 64.0,
                    durability_damage: 0,
                    description: None,
                },
            );
            game.server_items = Some(std::sync::Arc::new(items));
            assert!(
                game.items().instrument(&stack).is_some(),
                "the world table carries test:horn"
            );
            *game.held_mut() = Some(stack.clone());
            game.screen = Screen::Playing;
            game.right = true;
            game.lan_acting = Some(1);
            game.use_instrument(&stack);
            assert!(game.using.is_some(), "the pack horn's use starts");
            for tick in 0..5 {
                game.tick_using();
                assert!(
                    game.using.is_some(),
                    "the pack horn is still held up at tick {tick}"
                );
            }
            for _ in 0..30 {
                if game.using.is_none() {
                    break;
                }
                game.tick_using();
            }
            assert!(
                game.using.is_none(),
                "the use ends once the instrument's use duration runs out"
            );
        })
        .expect("prepared resources");
    }

    /// A use ticked with the item's data read in place ends tick by tick exactly as one
    /// that copied it every tick: a drawn bow, a raised shield, a meal and a drink that finish, a bundle that ticks
    /// and finishes, a spyglass and an item with no use at all.
    #[test]
    #[ignore = "daily"]
    fn a_use_ticked_with_the_item_data_borrowed_ends_as_one_with_a_copy_does() {
        let run = |item: &str, ticks: usize, eager: bool| {
            USE_EAGER_COPY.set(eager);
            let mut seen = String::new();
            with_game(item, |game| {
                game.screen = Screen::Playing;
                game.right = true;
                game.lan_acting = Some(1);
                game.creative = false;
                if let Some(p) = game.player.as_mut() {
                    p.health.food.food = 6;
                }
                let _ = game.start_using_item();
                for tick in 0..ticks {
                    game.tick_using();
                    let food = game.player.as_ref().map(|p| p.health.food.food);
                    seen.push_str(&format!(
                        "{tick}: {:?} {:?} {food:?} {:?}\n",
                        game.using,
                        game.held(),
                        game.guest_entity_events
                    ));
                }
            })
            .expect("prepared resources required");
            USE_EAGER_COPY.set(false);
            seen
        };
        for (item, ticks) in [
            ("minecraft:bow", 30),
            ("minecraft:shield", 30),
            ("minecraft:cooked_beef", 40),
            ("minecraft:potion", 40),
            ("minecraft:bundle", 210),
            ("minecraft:spyglass", 10),
            ("minecraft:stone", 3),
        ] {
            let copy = run(item, ticks, true);
            let borrowed = run(item, ticks, false);
            assert_eq!(borrowed, copy, "{item}");
        }
    }

    /// `InstrumentItem.use` and its held-up tick read the active world item
    /// table, so a pack-overridden built-in instrument and a pack-defined
    /// instrument both play their pack's sound at `range / 16`, apply its
    /// cooldown (`floor(use_duration * 20)`), and stay held up that many ticks.
    #[test]
    #[ignore = "daily"]
    fn goat_horn_use_reads_world_pack_instruments() {
        with_game("minecraft:goat_horn", |game| {
            let mut items = game.items().clone();
            items.instruments.insert(
                "minecraft:ponder_goat_horn".into(),
                horizon_client::items::Instrument {
                    sound: "test:ponder_override".into(),
                    use_duration: 3.0,
                    range: 32.0,
                    durability_damage: 0,
                    description: None,
                },
            );
            items.instruments.insert(
                "test:horn".into(),
                horizon_client::items::Instrument {
                    sound: "test:custom_horn".into(),
                    use_duration: 5.0,
                    range: 48.0,
                    durability_damage: 0,
                    description: None,
                },
            );
            game.server_items = Some(std::sync::Arc::new(items));
            game.screen = Screen::Playing;
            game.right = true;

            for (id, expected_sound, expected_volume, expected_ticks) in [
                (
                    "minecraft:ponder_goat_horn",
                    "test:ponder_override",
                    2.0f32,
                    60,
                ),
                ("test:horn", "test:custom_horn", 3.0f32, 100),
            ] {
                let mut stack = ItemStack::new("minecraft:goat_horn", 1);
                stack
                    .data_mut()
                    .set_other("minecraft:instrument", Some(Tag::String(id.into())));
                *game.held_mut() = Some(stack.clone());
                game.cooldowns.remove("minecraft:goat_horn");
                game.using = None;
                game.audio.capture = Some(Vec::new());

                game.use_instrument(&stack);

                let sounds = game.audio.capture.take().unwrap_or_default();
                assert_eq!(sounds.len(), 1, "{id}: expected one horn sound");
                assert_eq!(sounds[0].event, expected_sound, "{id}");
                assert_eq!(sounds[0].volume, expected_volume, "{id}");
                let cooldown = game
                    .cooldowns
                    .remaining()
                    .find(|(group, _)| group.as_ref() == "minecraft:goat_horn")
                    .map(|(_, ticks)| ticks);
                assert_eq!(cooldown, Some(expected_ticks), "{id}");
                assert!(game.using.is_some(), "{id}: horn should start being used");
                for _ in 0..(expected_ticks - 1) {
                    game.tick_using();
                    assert!(game.using.is_some(), "{id}: still held up");
                }
                game.tick_using();
                assert!(game.using.is_none(), "{id}: stops after use_duration");
            }
        })
        .expect("prepared resources");
    }

    /// A LAN guest blowing a goat horn whose instrument is overridden or added
    /// by a world data pack resolves the pack's sound in `guest_use_item`, so
    /// `guest_instrument_sound` captures and forwards it instead of leaving it
    /// unmatched, and applies the pack's cooldown.
    #[test]
    #[ignore = "daily"]
    fn guest_horn_use_broadcasts_world_pack_instrument_sound() {
        crate::game::native_guest_turn_tests::with_guests(|game| {
            let mut items = game.items().clone();
            items.instruments.insert(
                "minecraft:ponder_goat_horn".into(),
                horizon_client::items::Instrument {
                    sound: "test:ponder_override".into(),
                    use_duration: 3.0,
                    range: 32.0,
                    durability_damage: 0,
                    description: None,
                },
            );
            items.instruments.insert(
                "test:horn".into(),
                horizon_client::items::Instrument {
                    sound: "test:custom_horn".into(),
                    use_duration: 5.0,
                    range: 48.0,
                    durability_damage: 0,
                    description: None,
                },
            );
            game.server_items = Some(std::sync::Arc::new(items));

            for (id, expected_sound, expected_ticks) in [
                ("minecraft:ponder_goat_horn", "test:ponder_override", 60),
                ("test:horn", "test:custom_horn", 100),
            ] {
                let mut stack = ItemStack::new("minecraft:goat_horn", 1);
                stack
                    .data_mut()
                    .set_other("minecraft:instrument", Some(Tag::String(id.into())));
                let gi = game
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guests
                    .connection_index(12)
                    .unwrap();
                game.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(12, |guest| {
                        guest.selected = 0;
                        guest.inventory[0] = Some(stack);
                    })
                    .unwrap();
                if let Some(play) = game.lan.as_mut().unwrap().play.get_mut(&12) {
                    play.cooldowns.remove("minecraft:goat_horn");
                }
                game.audio.capture = Some(Vec::new());

                let consumed = game.guest_use_item(12, gi, Hand::Main, None).unwrap();
                assert!(consumed, "{id}: guest horn use should succeed");

                // `guest_instrument_sound` removes the matched horn sound from
                // `audio.capture` when forwarding it as an entity-bound sound.
                let leftover = game.audio.capture.take().unwrap_or_default();
                assert!(
                    leftover.iter().all(|s| s.event != expected_sound),
                    "{id}: pack horn sound {expected_sound} should be matched and forwarded, not left in capture: {leftover:?}"
                );
                let cooldown = game.lan.as_ref().unwrap().play[&12]
                    .cooldowns
                    .remaining()
                    .find(|(group, _)| group.as_ref() == "minecraft:goat_horn")
                    .map(|(_, ticks)| ticks);
                assert_eq!(cooldown, Some(expected_ticks), "{id}");
            }
        });
    }
}
