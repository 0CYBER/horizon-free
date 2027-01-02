use super::*;
use crate::game::item_abilities::ability;
use crate::game::remote_vehicles::{EntityPick, PickKind};
use horizon_client::mobs::leash::{
    BoatClick, BoatLeashHolder, ClickAnswer, Holder, LeashClick, LeashItem, is_leashable,
};

impl Game<'_> {
    /// A click with `hand`'s item on this client's copy of `clicked`, whose own lead is `leash`.
    pub(in crate::game) fn remote_leash_click(
        &self,
        clicked: Holder,
        leash: Option<Holder>,
        hand: Hand,
    ) -> LeashClick {
        let stack = match hand {
            Hand::Main => self.stack_in(self.selected),
            Hand::Off => self.offhand.as_ref(),
        };
        let item = match stack {
            Some(s) if &*s.item == "minecraft:lead" => LeashItem::Lead,
            Some(s) if self.stack_shears(s, ability::SHEARS_HARVEST) => LeashItem::Shears,
            _ => LeashItem::Other,
        };
        let is_player = |id: u32| {
            self.remote
                .as_ref()
                .is_some_and(|r| r.level_players.contains_key(&(id as i32)))
        };
        LeashClick {
            leashable: match clicked {
                Holder::Mob(id) => self.mob_by_id(id).is_none_or(|m| is_leashable(m.species())),
                _ => true,
            },
            item,
            holder: leash.map(|holder| match holder {
                Holder::Player => BoatLeashHolder::Clicker,
                Holder::Mob(id) if is_player(id) => BoatLeashHolder::OtherPlayer,
                _ => BoatLeashHolder::NotPlayer,
            }),
            holds_leads: self.mobs.iter().any(|m| m.extra.leash == Some(clicked))
                || self.boats.iter().any(|b| b.leash == Some(clicked)),
        }
    }

    /// What this client's copy of the boat at `i` answers a click with `hand`'s item.
    pub(super) fn remote_boat_answer(&self, i: usize, hand: Hand, sneaking: bool) -> ClickAnswer {
        let b = &self.boats[i];
        let leash = self.remote_leash_click(Holder::Boat(b.id), b.leash, hand);
        BoatClick {
            chest: b.chest,
            item: leash.item,
            holder: leash.holder,
            holds_leads: leash.holds_leads,
            sneaking,
            out_of_control: b.out_of_control >= 60.0,
            has_room: self.boat_has_room(i),
        }
        .client_answer()
    }

    /// `Minecraft.startUseItem`'s entity turn for `hand`: Interact goes to
    /// the server, and whether the click ends there is what this client's
    /// copy of the entity answers (`MultiPlayerGameMode.interact`).
    pub(super) fn remote_use_entity(&mut self, hand: Hand) -> bool {
        // A menu this use opens (a chest minecart's) is no clicked block's.
        if let Some(r) = self.remote.as_mut() {
            r.use_target = None;
        }
        let sneaking = self.remote_shift_down();
        // The crosshair's entity, of any kind, as for an attack.
        let Some(pick) = self.crosshair_entity(false) else {
            return false;
        };
        // Minecraft.startUseItem: an entity outside the world border ends the
        // click before MultiPlayerGameMode.interact (no Interact, no swing, no
        // other hand, no Item.use).
        if self
            .remote_pick_block_pos(&pick)
            .is_some_and(|pos| !self.border.contains(f64::from(pos[0]), f64::from(pos[2])))
        {
            return true;
        }
        // A boat, minecart, item frame, armor stand or painting: the server uses it
        // (AbstractBoat.interact boards it).
        if pick.kind == PickKind::Object {
            let hit = pick.object_hit();
            // Interaction.interact answers SUCCESS when it responds and
            // CONSUME otherwise: both end the click (nothing behind the box
            // is used), but only SUCCESS swings; the packet carries the hand.
            let response = self.interactions.get(&hit.id).map(|i| i.response);
            // Objects whose interact passes (primed TNT, paintings, empty or fixed
            // item frames, boats sneaked at or out of control, carts that pass)
            // leave each hand's turn to its item: a crossbow aimed at it shoots.
            let is_painting = self.paintings.iter().any(|p| p.id as i32 == hit.id);
            let is_tnt = self.tnts.iter().any(|t| t.id as i32 == hit.id);
            let is_falling = self.falling.iter().any(|f| f.id as i32 == hit.id);
            let is_general = self
                .remote
                .as_ref()
                .is_some_and(|r| r.general_entities.shown(hit.id).is_some());
            let held = self.with_hand(hand, |g| g.held().cloned());
            let frame_passes = self
                .item_frames
                .iter()
                .find(|f| f.id as i32 == hit.id)
                .map(|f| item_frame_interact_passes(f.fixed, f.item.is_some(), held.is_some()));
            let boat = self.boats.iter().position(|b| b.id as i32 == hit.id);
            let boat_answer = boat.map(|i| self.remote_boat_answer(i, hand, sneaking));
            let (cart_passes, is_rideable_cart) = self
                .carts
                .iter()
                .find(|c| c.id as i32 == hit.id)
                .map(|c| {
                    let ridden = self.riding == Some(c.id)
                        || self.mobs.iter().any(|m| m.extra.mount == Some(c.id));
                    (
                        c.kind
                            .interact_passes(sneaking, ridden, self.can_use_game_master_blocks()),
                        c.kind == crate::game::minecarts::CartKind::Rideable,
                    )
                })
                .unwrap_or((false, false));
            // Cushion.interact on a client: PASS when sneaked at or when
            // something already sits on it, CONSUME (no swing) otherwise.
            let is_cushion = self.cushions.iter().any(|c| c.id as i32 == hit.id);
            let cushion_passes = is_cushion
                && (sneaking
                    || self.riding.is_some_and(|r| r as i32 == hit.id)
                    || self
                        .mobs
                        .iter()
                        .any(|m| m.extra.mount.is_some_and(|r| r as i32 == hit.id)));
            let passes = is_painting
                || is_tnt
                || is_falling
                || is_general
                || frame_passes.unwrap_or(false)
                || boat_answer == Some(ClickAnswer::Pass)
                || cart_passes
                || cushion_passes;
            // An empty frame can pass on the main hand and accept the off-hand item, and so can a
            // boat (a lead). So can any object while the main hand's item cools down. A boat's
            // off hand gets here only after the main hand's turn passed or a mod failed it.
            if response.is_none()
                && frame_passes.is_none()
                && boat.is_none()
                && hand == Hand::Off
                && !passes
                && !self.with_hand(Hand::Main, |g| g.held_on_cooldown())
            {
                return false;
            }
            self.send_interact(&pick, hand_id(hand), sneaking);
            if let Some(done) = self.entity_interaction(hand, hit.id) {
                return done;
            }
            // MultiPlayerGameMode.interact: an item on cooldown passes once the packet is sent.
            if passes || self.with_hand(hand, |g| g.held_on_cooldown()) {
                return false;
            }
            // Minecart.interact resets the passenger's easing baseline on
            // a successful boarding click, not on SetPassengers (commands
            // can mount a player without this interaction).
            if let Some(i) = self.carts.iter().position(|c| {
                c.id as i32 == hit.id && c.kind == crate::game::minecarts::CartKind::Rideable
            }) {
                self.carts
                    .update(i, |c| c.player_rotation_offset = c.rotation_offset);
            }
            // MinecartCommandBlock.interact on the client: the editor opens.
            if self.carts.iter().any(|c| {
                c.id as i32 == hit.id && c.kind == crate::game::minecarts::CartKind::CommandBlock
            }) {
                self.open_cart_command_block(hit.id as u32);
            }
            // Minecart.interact boards the cart and answers CONSUME on the client,
            // which ends the click without an arm swing. AbstractBoat.interact
            // answers SUCCESS there, which swings, but CONSUME when a lead ties
            // it. Cushion.interact answers CONSUME there too.
            let consumes =
                is_rideable_cart || is_cushion || boat_answer == Some(ClickAnswer::Consume);
            if remote_object_swings(response, consumes) {
                self.with_hand(hand, Game::swing_arm);
            }
            return true;
        }
        if let PickKind::Mob(i) = pick.kind {
            let id = pick.id;
            self.send_interact(&pick, hand_id(hand), sneaking);
            if let Some(done) = self.entity_interaction(hand, id) {
                return done;
            }
            // MultiPlayerGameMode.interact: as for the objects above.
            if self.with_hand(hand, |g| g.held_on_cooldown()) {
                return false;
            }
            // Player.interactOn: another player passes, and so does a mob
            // the held item means nothing to: the item is used instead.
            let player = self
                .remote
                .as_ref()
                .is_some_and(|r| r.level_players.contains_key(&id));
            if !player && self.remote_mob_takes(i, hand) {
                self.remote_feed_particles(i, hand);
                // As for the objects above, only SUCCESS swings the hand: a
                // CONSUME ends the click without one.
                if self.remote_mob_swings(i, hand) {
                    self.with_hand(hand, Game::swing_arm);
                }
                return true;
            }
            if !player
                && self.with_hand(hand, |g| {
                    g.item_interact_mob(Some(crate::game::InteractTarget {
                        id,
                        location: pick.location,
                    }))
                })
            {
                return true;
            }
            return false;
        }
        // Any other pickable entity: `Entity.interact` passes, so the item is used after it.
        self.send_interact(&pick, hand_id(hand), sneaking);
        false
    }
    /// `Entity.blockPosition` of the entity `pick` names, on this client's
    /// level: None when this client has no position for it.
    fn remote_pick_block_pos(&self, pick: &EntityPick) -> Option<[i32; 3]> {
        let position = match pick.kind {
            PickKind::Mob(i) => self
                .mobs
                .get(i)
                .map(|m| [m.position.x, m.position.y, m.position.z]),
            PickKind::Projectile(i) => self
                .creatures
                .projectiles
                .get(i)
                .map(|p| [p.position.x, p.position.y, p.position.z]),
            _ => {
                let id = pick.id;
                self.level_dragon_part(id as u32)
                    .or_else(|| self.level_entity(id))
                    .and_then(|target| self.target_position(target))
                    .or_else(|| self.object_target(id).map(|(_, _, at)| at))
                    .or_else(|| {
                        self.remote_knots
                            .get(&(id as u32))
                            .map(|&fence| horizon_client::mobs::leash::knot_state(fence).position)
                            .map(|p| [p.x, p.y, p.z])
                    })
            }
        }?;
        Some(position.map(|v| v.floor() as i32))
    }
    /// A synthetic empty-hand click on the block at `pos` (the control
    /// socket's `signedit` on a remote server): the server uses the block
    /// as a real click would — for a sign it reserves the editor for this
    /// player and answers with `OpenSignEditor`. The face is the one
    /// toward the player's eyes; the server derives the sign's side from
    /// the player's position.
    pub(in crate::game) fn remote_click_block(&mut self, pos: [i32; 3]) {
        let centre = [
            f64::from(pos[0]) + 0.5,
            f64::from(pos[1]) + 0.5,
            f64::from(pos[2]) + 0.5,
        ];
        let eye = self.eye_position().unwrap_or(centre);
        let d = [eye[0] - centre[0], eye[1] - centre[1], eye[2] - centre[2]];
        let axis = (0..3)
            .max_by(|&a, &b| {
                d[a].abs()
                    .partial_cmp(&d[b].abs())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .unwrap_or(2);
        let (face, cursor) = match axis {
            0 if d[0] >= 0.0 => (5, [1.0, 0.5, 0.5]),
            0 => (4, [0.0, 0.5, 0.5]),
            1 if d[1] >= 0.0 => (1, [0.5, 1.0, 0.5]),
            1 => (0, [0.5, 0.0, 0.5]),
            _ if d[2] >= 0.0 => (3, [0.5, 0.5, 1.0]),
            _ => (2, [0.5, 0.5, 0.0]),
        };
        let sequence = self.next_sequence();
        self.send(S::UseItemOn(play::UseItemOn {
            hand: hand_id(Hand::Main),
            pos,
            face,
            cursor,
            inside: false,
            world_border: false,
            sequence,
        }));
    }
    /// MultiPlayerGameMode.useItemOn for `hand`: whether the click ends there
    /// (the block reacts, or a block item is placed).
    pub(super) fn remote_use_item_on(&mut self, hand: Hand) -> bool {
        self.with_player_block_edit(|g| g.remote_use_item_on_inner(hand))
    }
    fn remote_use_item_on_inner(&mut self, hand: Hand) -> bool {
        let held = self.with_hand(hand, |g| g.held().cloned());
        let held_block = held
            .as_ref()
            .and_then(|h| self.items().get(&h.item))
            .is_some_and(|i| i.block.is_some());
        let debug_stick = held
            .as_ref()
            .is_some_and(|stack| &*stack.item == "minecraft:debug_stick");
        if let Some(hit) = self.pick() {
            // MultiPlayerGameMode.useItemOn: a block outside the world border
            // answers FAIL before startPrediction, so nothing is predicted or
            // sent (no sequence either), and Minecraft.startUseItem ends the
            // click there: no swing, no other hand, no Item.use.
            if !self
                .border
                .contains(f64::from(hit.pos[0]), f64::from(hit.pos[2]))
            {
                return true;
            }
            use mod_api::InteractionResult as Answer;
            use mod_api::TriState;
            let spectator = self.spectator();
            // RightClickBlock on this client, where performUseItemOn starts,
            // for a spectator too (whose use only opens menus on the server):
            // it may force the block's use or the item's useOn, or answer for
            // both.
            let (mut canceled, mut use_block, mut use_item) =
                (None, TriState::Default, TriState::Default);
            match self.right_click_block(&hit, hand, held.as_ref()) {
                crate::game::native_hooks::BlockClickAnswer::Go {
                    use_block: block,
                    use_item: item,
                } => (use_block, use_item) = (block, item),
                crate::game::native_hooks::BlockClickAnswer::Canceled(answer) => {
                    canceled = Some(answer);
                }
            }
            // The held item's onItemUseFirst on this client: the broadcast
            // event skips the item's before-block Part when canceled. Only
            // non-PASS answers end the block interaction; PASS goes
            // on to the block (a Part's answer comes from the server).
            if canceled.is_none()
                && !spectator
                && use_item.or(true)
                && let Some(stack) = held.as_ref()
            {
                canceled = self
                    .use_item_on_block(&hit, hand, Some(stack), mod_api::UsePhase::ItemBeforeBlock)
                    .filter(|answer| *answer != Answer::Pass);
            }
            // Player.isSecondaryUseActive with something in either hand
            // keeps the block from reacting by default; an explicit block
            // allow overrides that skip, and False always skips the block.
            let sneaking = self.remote_shift_down();
            let hands_full = self.stack_in(self.selected).is_some() || self.offhand.is_some();
            let block_used = canceled.is_none() && use_block.or(!(sneaking && hands_full));
            let item_forced = use_item == TriState::True;
            let item_used = canceled.is_none()
                && use_item.or(true)
                && (self.may_build()
                    || self.with_hand(hand, |g| g.can_place_on_in_adventure(hit.pos)))
                && held
                    .as_ref()
                    .is_none_or(|stack| self.items().get(&stack.item).is_some())
                && (item_forced
                    || held.as_ref().is_some_and(|stack| {
                        self.items().get(&stack.item).is_some_and(|info| {
                            !self
                                .cooldowns
                                .is_on_cooldown(&horizon_client::cooldowns::group(
                                    stack,
                                    info.use_cooldown.as_ref(),
                                ))
                        })
                    }));
            let block_answer = if !spectator && block_used {
                self.use_item_on_block(&hit, hand, held.as_ref(), mod_api::UsePhase::Block)
            } else {
                None
            };
            let vanilla_block = block_used && block_answer.is_none();
            let seq = self.next_sequence();
            // ShelfBlock.useItemOn consumes a nonempty main-hand click client-side
            // without predicting the inventory swap or swinging.
            let shelf_reacts = hand == Hand::Main
                && held.is_some()
                && vanilla_block
                && self.shelf_hit(&hit).is_some();
            let (result, changes) = if let Some(answer) = block_answer {
                if let Some(result) = crate::game::native_hooks::block_use_result(answer) {
                    (result, DryUse::default())
                } else if hand == Hand::Main {
                    self.remote_block_template_hand(hand, &hit, held.as_ref(), true)
                } else {
                    (InteractionResult::Pass, DryUse::default())
                }
            } else if !spectator && vanilla_block {
                // useItemOn runs for either hand; useWithoutItem (inside
                // `remote_block_reacts`) for the main hand only.
                self.remote_block_reacts_hand(hand, &hit, held.as_ref())
            } else {
                (InteractionResult::Pass, DryUse::default())
            };
            // AbstractCauldronBlock.useItemOn, either hand: CauldronInteractions
            // answers on the client as on the server and only the server acts,
            // so a bucket the cauldron takes is not used again (UseItem).
            // `remote_block_reacts` asks for either hand too; a Pass here is the
            // same answer, and a use that consumed the click skipped it above.
            let result =
                if result.consumes_action() || spectator || !vanilla_block || hand == Hand::Main {
                    result
                } else {
                    match self.with_hand(hand, |game| game.cauldron_outcome(hit.pos, held.as_ref()))
                    {
                        horizon_client::cauldron::Outcome::Success => InteractionResult::Success,
                        horizon_client::cauldron::Outcome::Consume => InteractionResult::Consume,
                        horizon_client::cauldron::Outcome::Pass => result,
                    }
                };
            // useItemOn on this client, for either hand, unless a sneak with
            // something in hand skips it: RedStoneOreBlock's dust, and the wick
            // smoke of a lit candle an empty hand snuffs (CandleBlock.useItemOn)
            // or a lit candle cake (CandleCakeBlock.useItemOn).
            if !spectator && vanilla_block {
                self.redstone_ore_particles(hit.pos);
                // `RedStoneOreBlock.useItemOn` on the server: SUCCESS (this
                // hand swings) whenever the held block cannot be placed in
                // this click's context, however the dry template above
                // answered (Pass). A placeable block still places below and
                // swings there, so gate on `redstone_ore_can_place` alone and
                // keep the dust and the placement path unchanged.
                if held_block
                    && !result.consumes_action()
                    && matches!(
                        &*self.block_name(hit.pos),
                        "minecraft:redstone_ore" | "minecraft:deepslate_redstone_ore"
                    )
                    && !self.redstone_ore_can_place(
                        hit.pos,
                        hit.face,
                        hit.point,
                        hit.inside,
                        sneaking,
                        held.as_ref(),
                    )
                {
                    self.with_hand(hand, Game::swing_arm);
                }
                let state = self.world.block(hit.pos[0], hit.pos[1], hit.pos[2]);
                let name = self.block_name(hit.pos);
                let lit =
                    self.pack.assets.registry.state(state).is_some_and(|s| {
                        s.properties.get("lit").map(String::as_str) == Some("true")
                    });
                let snuffs = if name.ends_with("candle_cake") {
                    hit.point[1] - f64::from(hit.pos[1]) > 0.5
                } else {
                    name.ends_with("candle") && self.may_build()
                };
                if held.is_none() && lit && snuffs {
                    self.candle_smoke(hit.pos, state);
                }
            }
            let result = if !spectator
                && vanilla_block
                && !result.consumes_action()
                && self.with_hand(hand, |g| g.predict_campfire_douse(&hit, held.as_ref(), seq))
            {
                InteractionResult::Success
            } else {
                result
            };
            let item_answer = if !spectator && !result.consumes_action() && item_used {
                self.use_item_on_block(&hit, hand, held.as_ref(), mod_api::UsePhase::ItemAfterBlock)
                    .or_else(|| {
                        held.as_ref()
                            .and_then(|stack| self.item_on_interaction(&hit, hand, stack))
                    })
            } else {
                None
            };
            let item_used =
                item_used && !spectator && !result.consumes_action() && item_answer.is_none();
            // DebugStickItem.useOn once the block passed: SUCCESS on the client
            // too (the hand swings below); only the server changes the block.
            let (result, changes) = if debug_stick && item_used {
                (InteractionResult::Success, DryUse::default())
            } else {
                (result, changes)
            };
            let reacts = result.consumes_action();
            // ArmorStandItem.useOn runs in startPrediction before the packet
            // goes out (the server may spawn the stand at once).
            let stand_fits = held
                .as_ref()
                .filter(|s| item_used && &*s.item == "minecraft:armor_stand")
                .map(|s| self.armor_stand_spawn(&hit, s).is_some());
            let cursor = [
                (hit.point[0] - f64::from(hit.pos[0])) as f32,
                (hit.point[1] - f64::from(hit.pos[1])) as f32,
                (hit.point[2] - f64::from(hit.pos[2])) as f32,
            ];
            self.send(S::UseItemOn(play::UseItemOn {
                hand: hand_id(hand),
                pos: hit.pos,
                face: i32::from(face_direction(hit.face)),
                cursor,
                inside: hit.inside,
                world_border: false,
                sequence: seq,
            }));
            // MultiPlayerGameMode.performUseItemOn: a spectator's use predicts
            // nothing and ends the click (CONSUME, no swing); the server opens
            // the block's menu. A cancelled RightClickBlock answers instead,
            // as for any player (below).
            if spectator && canceled.is_none() {
                return true;
            }
            // A cancelled RightClickBlock's answer, once the packet went out
            // (startPrediction sends it whatever the use): SUCCESS swings
            // here, and PASS goes on to useItem and the other hand.
            if let Some(answer) = canceled {
                if answer == Answer::Success {
                    self.with_hand(hand, Game::swing_arm);
                }
                return answer.consumes_action() || answer == Answer::Fail;
            }
            // Only a predicted placement (predict_place) marks a cell whose
            // resend plays a place sound: an empty hand or a non-block item
            // places nothing (BlockItem.place is where the sound comes from).
            if let Some(r) = self.remote.as_mut() {
                r.use_target = Some(hit.pos);
            }
            if let Some(answer) = item_answer {
                if answer == Answer::Success {
                    self.with_hand(hand, Game::swing_arm);
                }
                return answer.consumes_action() || answer == Answer::Fail;
            }
            if shelf_reacts {
                return true;
            }
            if reacts {
                // BeehiveBlock.useItemOn's glass-bottle branch runs on this
                // client too: the bottle shrinks (unconditionally, creative
                // included) and a honey bottle takes its place at once (the
                // server's copy confirms it by inventory sync). Asked before
                // `predict_use` applies the predicted honey reset. The shears
                // branch is server-only and swaps nothing here. Overflow is
                // not dropped locally: the server drops the honey bottle
                // with its own entity id, and a local drop would stand
                // beside it as a phantom second item.
                let beehive_bottle = vanilla_block
                    && held
                        .as_ref()
                        .is_some_and(|s| &*s.item == "minecraft:glass_bottle")
                    && self
                        .hive_state(hit.pos)
                        .is_some_and(|(honey, _)| honey == Some(5));
                self.predict_use(&changes, seq);
                if beehive_bottle {
                    self.with_hand(hand, Game::beehive_bottle_result);
                }
                // LeverBlock.useWithoutItem on the client: the predicted pull puffs.
                if vanilla_block || block_answer == Some(Answer::TryWithEmptyHand) {
                    if &*self.block_name(hit.pos) == "minecraft:lever" {
                        self.lever_puff(hit.pos);
                    }
                    self.open_command_block_if_editable((hit.pos[0], hit.pos[1], hit.pos[2]));
                    self.open_block_editor_if_editable((hit.pos[0], hit.pos[1], hit.pos[2]));
                }
                // MultiPlayerGameMode.useItemOn: SUCCESS SwingSource.CLIENT
                // (a chest, barrel, furnace, …). CONSUME does not swing.
                if result.should_swing() && block_answer != Some(Answer::SuccessServer) {
                    self.with_hand(hand, Game::swing_arm);
                }
            } else if item_used
                && held_block
                && held.as_ref().is_some_and(|s| self.places_on_fluid(s))
            {
                // PlaceOnFluidBlockItem.useOn passes so the client sends UseItem.
                return false;
            } else if item_used && held.as_ref().is_some_and(|s| &*s.item == "minecraft:brush") {
                // BrushItem.useOn: brushing starts here (CONSUME, no swing); the
                // server brushes and the dust is this client's own.
                self.with_hand(hand, Game::start_using_item);
                return true;
            } else if item_used
                && let Some(stack) = held.as_ref().filter(|s| &*s.item == "minecraft:bone_meal")
                && self.with_hand(hand, |g| g.remote_bone_meal_succeeds(&hit, stack))
            {
                // BoneMealItem.useOn succeeded on this client's level (SUCCESS;
                // the server grows the plant): this hand swings and the click
                // ends, so the other hand (a torch) is never tried.
                self.with_hand(hand, Game::swing_arm);
                return true;
            } else if let Some(fits) = stand_fits {
                // ArmorStandItem.useOn on a client level: SUCCESS (swing) once
                // the stand fits, before the server spawns it, else FAIL.
                // Either ends the click.
                if fits {
                    self.with_hand(hand, Game::swing_arm);
                }
                return true;
            } else if let Some(stack) = held.as_ref().filter(|_| item_used).filter(|s| {
                horizon_client::block_entity_item::is_spawn_egg(s, world_items!(self).get(&s.item))
            }) {
                // SpawnEggItem.useOn on a client level: FAIL for a mob that
                // cannot spawn (the click ends, no swing), else SUCCESS (swing).
                // Either way no UseItem follows, so the server does not spawn
                // a second mob from the fluid ray. ItemStack.useOn's adventure
                // predicate was checked before selecting this phase.
                if self.spawn_egg_allowed(stack) {
                    self.with_hand(hand, Game::swing_arm);
                }
                return true;
            } else if let Some(stack) = held
                .as_ref()
                .filter(|_| item_used)
                .filter(|s| crate::game::minecarts::CartKind::from_id(&s.item).is_some())
            {
                // MinecartItem.useOn on a client level: SUCCESS (swing) on a rail, or FAIL for
                // another block or an item that makes no cart. Either ends the click.
                let rail = self.rail(None, hit.pos[0], hit.pos[1], hit.pos[2]);
                if rail.is_some() && self.cart_item_kind(stack).is_some() {
                    self.with_hand(hand, Game::swing_arm);
                }
                return true;
            } else if let Some(stack) = held.as_ref().filter(|_| item_used).filter(|s| {
                matches!(
                    &*s.item,
                    "minecraft:flint_and_steel" | "minecraft:fire_charge"
                )
            }) {
                if self.predict_fire_starter(stack, &hit, hand, seq) {
                    self.with_hand(hand, Game::swing_arm);
                }
                return true;
            } else if let Some(stack) = held
                .as_ref()
                .filter(|_| item_used)
                .filter(|s| self.stack_fire_starter(s))
                && self.predict_fire_starter(stack, &hit, hand, seq)
            {
                // A non-fire-starter stack granted `firestarter_light` ends the
                // click only when it actually lights or primes; otherwise
                // `use_tool` returns PASS and the click falls through to other
                // item handlers, block placement, or the off hand.
                self.with_hand(hand, Game::swing_arm);
                return true;
            } else if item_used
                && held.as_ref().is_some_and(|s| {
                    world_items!(self)
                        .get(&s.item)
                        .is_some_and(|i| i.cushion_color.is_some())
                })
            {
                // CushionItem.useOn on a client level: SUCCESS (swing) once
                // `canBePlacedAt` holds, before the server's own checks, else
                // FAIL. Either ends the click.
                if self.cushion_spawn(&hit).is_some() {
                    self.with_hand(hand, Game::swing_arm);
                }
                return true;
            } else if let Some(stack) = held.as_ref().filter(|_| item_used)
                && &*stack.item == "minecraft:potion"
                && stack.potion() == Some("minecraft:water")
                && hit.face != [0, -1, 0]
                && self
                    .named_block_in_tag("minecraft:convertible_to_mud", &self.block_name(hit.pos))
                && (self.may_build()
                    || self.with_hand(hand, |g| g.can_place_on_in_adventure(hit.pos)))
            {
                // PotionItem.useOn on a client level: SUCCESS. The bottle is
                // poured out into the hand and the block turns to mud here at
                // once; the sounds (`playSound(null, ...)`) and the splash
                // particles (`sendParticles`) are the server's.
                if let Some(mud) = self.pack.assets.registry.default_state("minecraft:mud") {
                    let pos =
                        horizon_core::position::BlockPos::new(hit.pos[0], hit.pos[1], hit.pos[2]);
                    self.predict_blocks(&vec![(pos, mud)], seq);
                }
                self.with_hand(hand, |g| {
                    g.filled_result(ItemStack::new("minecraft:glass_bottle", 1))
                });
                self.with_hand(hand, Game::swing_arm);
                return true;
            } else if item_used
                && held
                    .as_ref()
                    .is_some_and(|s| &*s.item == "minecraft:end_crystal")
            {
                // EndCrystalItem.useOn consumes the click whether it fits or fails:
                // SUCCESS spends the crystal and swings this hand, a FAIL does neither.
                if self.end_crystal_fits(&hit) {
                    self.with_hand(hand, Game::consume_held);
                    self.with_hand(hand, Game::swing_arm);
                }
                return true;
            } else if let Some(stack) = held.as_ref().filter(|_| item_used)
                && (self.with_hand(hand, |g| g.predict_item_on_block(stack, &hit))
                    || self.predict_map_on_banner(stack, &hit))
            {
                // Item.useOn succeeded here (InteractionResult.SUCCESS):
                // this hand swings and the click ends, so the other hand
                // (a shield, a torch) is never tried.
                self.with_hand(hand, Game::swing_arm);
                return true;
            }
            if item_used
                && held_block
                && let Some(stack) = &held
            {
                if let Some(placed) = self.remote_can_place(&hit, stack) {
                    self.predict_held_block(hand, stack, &placed, seq);
                } else {
                    // BlockItem.useOn: a consumable that could not be placed is used.
                    // A full player's FAIL still ends the click.
                    if self.may_build()
                        && let Some(info) = self.items().get(&stack.item).cloned()
                    {
                        self.with_hand(hand, |g| g.start_eating(&info));
                    }
                    if let Some(r) = self.remote.as_mut() {
                        // A resend of the refused target plays no placement sound.
                        r.placing = None;
                    }
                }
                // BlockItem.place returns FAIL when placement is rejected:
                // stop this click without trying the item or the other hand.
                return true;
            }
            return reacts;
        }
        false
    }
}
