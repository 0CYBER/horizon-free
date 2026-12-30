//! `/give`'s handing over of one stack.
use super::{Game, Target};
use horizon_client::items::ItemStack;
use horizon_core::provenance::{Actor, MintSource};

impl Game<'_> {
    /// Observe the target after the command's player turn has returned its inventory.
    pub(super) fn observe_give<R>(
        &mut self,
        conn: Option<u32>,
        give: impl FnOnce(&mut Self) -> R,
    ) -> R {
        use horizon_core::provenance::Cause;
        if let Some(conn) = conn.filter(|conn| self.lan_acting == Some(*conn))
            && self
                .lan
                .as_ref()
                .is_some_and(|host| host.hub.provenance_on())
        {
            return self.observe_acting_give(conn, give);
        }
        let before = conn.and_then(|conn| self.provenance_player_before(conn, None));
        let actor = self.command_mint_actor();
        let result = give(self);
        if let Some(before) = before {
            self.provenance_player_after(before, Cause::Command, Some(actor));
        }
        result
    }

    fn observe_acting_give<R>(&mut self, conn: u32, give: impl FnOnce(&mut Self) -> R) -> R {
        use horizon_client::lan::provenance::View;
        use horizon_core::provenance::{Cause, Location, Transaction};

        let actor = self.command_mint_actor();
        let Some(player) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn).map(|guest| guest.uuid))
        else {
            return give(self);
        };
        let visit = |view: &mut View<'_>, inventory: &mut [Option<ItemStack>]| {
            for (slot, stack) in inventory.iter_mut().enumerate() {
                view.slot(
                    Location::PlayerSlot {
                        player,
                        slot: slot as u16,
                    },
                    stack,
                );
            }
        };
        // The host's lock is taken for the snapshot alone and dropped before the command runs:
        // the command's own mints lock it again.
        let before = {
            let Some(host) = self.lan.as_mut() else {
                return give(self);
            };
            let Some(observer) = host.hub.provenance_host_mut() else {
                return give(self);
            };
            let max = |stack: &ItemStack| stack.max_stack_size(world_items!(self));
            let mut before = observer.snapshot(&max);
            visit(&mut before, &mut self.inventory);
            before.finish()
        };
        let result = give(self);
        if let Some(host) = self.lan.as_mut() {
            let tick = host.hub.ticks;
            if let Some(mut observer) = host.hub.provenance_host_mut() {
                let max = |stack: &ItemStack| stack.max_stack_size(world_items!(self));
                let mut after = observer.hygiene_and_collect(&max);
                visit(&mut after, &mut self.inventory);
                let after = after.finish();
                observer.transaction(
                    &Transaction::new(tick, actor, Cause::Command)
                        .mint(MintSource::Command)
                        .before(&before)
                        .after(&after),
                );
            }
        }
        result
    }

    /// Publish the committed increase after inventory or world writes. A command
    /// may run in a mod's transaction, where rollback discards this effect.
    pub(super) fn command_minted_quantity(
        &mut self,
        stack: &mut ItemStack,
        count: u32,
        issuer: Actor,
    ) {
        if count == 0 {
            return;
        }
        let Some(mint) = crate::game::provenance_mint::MintHost::new(self.lan.as_ref(), self.dim)
        else {
            return;
        };
        let position = self
            .target_position(Target::Player)
            .unwrap_or_else(|| self.source_position());
        let at = mint.block(position.map(|v| v.floor() as i32), u16::MAX);
        if let Some(event) = mint.prepare(
            world_items!(self),
            stack,
            if matches!(issuer, Actor::Mod) {
                MintSource::Mod
            } else {
                MintSource::Command
            },
            issuer,
            at,
            Some(count),
        ) {
            self.after_commit(crate::game::transactions::After::ProvenanceMint(Box::new(
                event,
            )));
        }
    }

    /// Hand over one stack from `cmd_give` or a mod to the acting player:
    /// `Inventory.add`, then what did not fit thrown from the eyes with no pickup delay and
    /// `owner` (the player's UUID) its only taker, or the fake item `makeFakeItem` flashes
    /// and the pickup sound when it all went in.
    pub(in crate::game) fn give_acting_stack(
        &mut self,
        stack: ItemStack,
        owner: Option<[i32; 4]>,
        issuer: Option<Actor>,
    ) {
        let uuid = self.native_acting_id();
        self.journal_player(uuid);
        let mut stack = stack;
        let maps = if matches!(issuer, Some(Actor::Mod)) {
            self.prepare_map_handout(&mut stack)
        } else {
            Vec::new()
        };
        // `GiveCommand.giveItem` flashes `prototypeItemStack.copy()`: one item.
        let total = stack.count;
        let mut flash = stack.clone();
        let left = if maps.is_empty() {
            self.add_stack_to_inventory(stack)
        } else {
            self.add_stack_to_inventory_with_instabuild(stack, false)
        };
        if !maps.is_empty()
            && let Some(rest) = left
        {
            let delivered = self.spill_map_handout(uuid, maps, total, rest, owner);
            self.command_minted_quantity(&mut flash, delivered, Actor::Mod);
            return;
        }
        if let Some(issuer) = issuer {
            let inserted = total - left.as_ref().map_or(0, |stack| stack.count);
            self.command_minted_quantity(&mut flash, inserted, issuer);
        }
        if let Some(rest) = left {
            self.after_commit(crate::game::transactions::After::GiveRest(
                uuid, rest, owner, issuer,
            ));
        } else {
            flash.count = 1;
            self.accept_map_handout(uuid, maps, total);
            self.after_commit(crate::game::transactions::After::GivePickup(uuid, flash));
        }
    }
    /// `give_acting_stack` for a refunded canceled toss: what does not fit is spawned at `at`
    /// without asking `item_toss` again, so a listener that cancels cannot loop.
    pub(in crate::game) fn give_acting_stack_untossed(
        &mut self,
        stack: ItemStack,
        at: [f64; 3],
        v: [f64; 3],
        owner: Option<[i32; 4]>,
    ) {
        let uuid = self.native_acting_id();
        self.journal_player(uuid);
        let mut flash = stack.clone();
        flash.count = 1;
        match self.add_stack_to_inventory(stack) {
            Some(rest) => {
                let spawned = self.spawn_item(rest, at, v, 0);
                if let Some(item) = spawned.and_then(|id| self.dropped_item_mut(id)) {
                    item.thrower = None;
                    item.target = owner;
                }
            }
            None => self.after_commit(crate::game::transactions::After::GivePickup(uuid, flash)),
        }
    }
    pub(in crate::game) fn give_pickup(&mut self, stack: ItemStack) {
        let p = self
            .target_position(Target::Player)
            .unwrap_or(self.source_position());
        // ItemEntity.makeFakeItem: the item only flashes out of the player's
        // head, and the pickup sound plays.
        let ItemStack {
            item,
            damage,
            extra,
            ..
        } = stack;
        self.give_flash(&item, damage, extra, p);
    }
    pub(in crate::game) fn give_origin(&self) -> [f64; 3] {
        let p = self
            .target_position(Target::Player)
            .unwrap_or(self.source_position());
        // Inventory full: Player.createItemStackToDrop (thrown from
        // the eyes), then setNoPickUpDelay and setTarget(player).
        self.eye_position()
            .unwrap_or([p[0], p[1] + self.target_eye_height(Target::Player), p[2]])
    }
    pub(in crate::game) fn give_remainder(
        &mut self,
        rest: ItemStack,
        owner: Option<[i32; 4]>,
        issuer: Option<Actor>,
    ) {
        let eye = self.give_origin();
        if let Some(id) = self.throw_from_eyes(rest, eye, false, false)
            && let Some(item) = self.dropped_item_mut(id)
        {
            item.thrower = None;
            item.pickup_delay = 0;
            item.target = owner;
            if let Some(issuer) = issuer {
                let mut stack = item.stack.clone();
                let count = stack.count;
                self.command_minted_quantity(&mut stack, count, issuer);
            }
        }
    }
}
