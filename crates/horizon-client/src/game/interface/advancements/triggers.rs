// Included in advancements/mod.rs to preserve its existing module scope.

impl Game<'_> {
    /// A player condition plus one entity (`player`, `entity` keys).
    pub(super) fn trigger_entity(&mut self, name: &str, key: &str, target: &EntityView) {
        let me = self.player_entity_for(name);
        let target = target.clone();
        let key = key.to_owned();
        self.trigger(name, move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            let ectx = adv::Entities {
                this: Some(&target),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &pctx, w) && adv::conditions(&c[&key], &ectx, w)
        });
    }
    /// `KilledTrigger` (`player_killed_entity`): the entity killed and the
    /// killing blow's damage source (none: any `killing_blow` fails).
    pub(super) fn trigger_killed(&mut self, target: &EntityView, blow: Option<&adv::DamageView>) {
        self.trigger_killed_as("minecraft:player_killed_entity", target, blow);
    }
    /// `KilledTrigger.trigger` for any of its three instances
    /// (`player_killed_entity`, `entity_killed_player`,
    /// `kill_mob_near_sculk_catalyst`).
    pub(super) fn trigger_killed_as(
        &mut self,
        name: &str,
        target: &EntityView,
        blow: Option<&adv::DamageView>,
    ) {
        let me = self.player_entity_for(name);
        let target = target.clone();
        let blow = blow.cloned();
        self.trigger(name, move |c, w| {
            adv::killed(c, &me, &target, blow.as_ref(), w)
        });
    }
    /// `KilledByArrowTrigger`: what the arrow killed and the weapon it came from.
    pub(super) fn trigger_killed_by_arrow(
        &mut self,
        victims: &[EntityView],
        weapon: Option<&ItemStack>,
    ) {
        let me = self.player_entity_for("minecraft:killed_by_arrow");
        let victims = victims.to_vec();
        let weapon = weapon.map(|s| item_view(s, &self.items().component_defaults));
        self.trigger("minecraft:killed_by_arrow", move |c, w| {
            adv::killed_by_arrow(c, &me, &victims, weapon.as_ref(), w)
        });
    }
    /// `LevitationTrigger`: how far the player rose from where it started
    /// levitating, and for how long.
    fn trigger_levitation(&mut self, start: [f64; 3], duration: i64) {
        let me = self.player_entity_for("minecraft:levitation");
        self.trigger("minecraft:levitation", move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &pctx, w)
                && (c["distance"].is_null() || adv::distance(&c["distance"], start, me.position))
                && adv::range_i(&c["duration"], duration)
        });
    }
    /// `ServerPlayer.tick`: `trackStartFallingPosition` and the end of a fall
    /// (`resetFallDistance`), `trackEnteredOrExitedLavaOnVehicle`, the way back
    /// from the Nether, and `onEffectAdded`, `onEffectUpdated` and
    /// `onEffectsRemoved`, which are seen as each tick ends.
    fn tick_marks(&mut self) {
        let Some(p) = self.player.as_ref() else {
            return;
        };
        let at = [p.position.x, p.position.y, p.position.z];
        let falling = p.fall_distance > 0.0;
        let dead = p.health.dead_or_dying();
        let lava = self
            .riding
            .and_then(|id| self.mobs.iter().find(|m| m.id == id))
            .is_some_and(|m| m.fluids.in_lava);
        match (falling, self.adv.marks.fall) {
            (true, None) => {
                self.adv.marks.fall = Some(at);
                // `trackStartFallingPosition`: the last blast is spent by the
                // fall (whatever made it), and counts only if the player was
                // above where it hit.
                if let Some((impact, cause)) = self.adv.marks.blast.take()
                    && impact[1] <= at[1]
                {
                    self.trigger_fall_after_explosion(impact, cause);
                }
            }
            // `resetFallDistance`: a fall ends by landing, climbing or water.
            (false, Some(start)) => {
                self.adv.marks.fall = None;
                if !dead {
                    self.trigger_distance("minecraft:fall_from_height", start);
                }
            }
            _ => {}
        }
        match (lava, self.adv.marks.lava_ride) {
            (true, None) => self.adv.marks.lava_ride = Some(at),
            (true, Some(start)) => self.trigger_distance("minecraft:ride_entity_in_lava", start),
            (false, Some(_)) => self.adv.marks.lava_ride = None,
            (false, None) => {}
        }
        // Back in the Overworld from the Nether: measured from where it was entered.
        if let Some(start) = self.adv.marks.nether
            && self.dim == Dim::Overworld
        {
            self.adv.marks.nether = None;
            self.trigger_distance("minecraft:nether_travel", start);
        }
        let effects = self.effects_seen();
        // `onEffectAdded`, `onEffectUpdated` (an `update` that changed the
        // duration, amplifier or flags too) and `onEffectsRemoved`.
        let changes = self.potions.effects.changes;
        if effects != self.adv.marks.effects || changes != self.adv.marks.effect_changes {
            self.adv.marks.effects = effects;
            self.adv.marks.effect_changes = changes;
            self.trigger_effects_changed(None);
        }
    }
    /// The (effect, amplifier) pairs `marks.effects` compares.
    fn effects_seen(&self) -> Vec<(&'static str, i32)> {
        self.potions
            .effects
            .list
            .iter()
            .map(|e| (e.id, e.amplifier))
            .collect()
    }
    /// `EffectsChangedTrigger` for a change the caller knows the source of;
    /// the end-of-tick check then does not fire it a second time.
    pub(super) fn trigger_effects_changed_by(&mut self, source: Option<EntityView>) {
        self.adv.marks.effects = self.effects_seen();
        self.adv.marks.effect_changes = self.potions.effects.changes;
        self.trigger_effects_changed(source);
    }
    /// `DistanceTrigger`: the player's `player` condition, `start_position`
    /// at `start`, and the `distance` from `start` to the player.
    pub(super) fn trigger_distance(&mut self, name: &str, start: [f64; 3]) {
        let me = self.player_entity_for(name);
        self.trigger(name, move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &pctx, w)
                && adv::location(&c["start_position"], start, w)
                && (c["distance"].is_null() || adv::distance(&c["distance"], start, me.position))
        });
    }
    /// `FallAfterExplosionTrigger.trigger`: a blast that hit the player at
    /// `impact` (made by `cause`, or by nothing), measured to where the
    /// player is now. `matches` tests `cause` only when the instance has one,
    /// and a missing cause fails it.
    fn trigger_fall_after_explosion(&mut self, impact: [f64; 3], cause: Option<EntityView>) {
        let me = self.player_entity_for("minecraft:fall_after_explosion");
        self.trigger("minecraft:fall_after_explosion", move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &pctx, w)
                && adv::location(&c["start_position"], impact, w)
                && (c["distance"].is_null() || adv::distance(&c["distance"], impact, me.position))
                && (c["cause"].is_null()
                    || cause.as_ref().is_some_and(|cause| {
                        let cctx = adv::Entities {
                            this: Some(cause),
                            origin: me.position,
                            tool: None,
                            block_pos: None,
                        };
                        adv::conditions(&c["cause"], &cctx, w)
                    }))
        });
    }
    /// `EffectsChangedTrigger`: the player's `effects`, and for an effect that
    /// `source` gave, that entity (`source`).
    fn trigger_effects_changed(&mut self, source: Option<EntityView>) {
        let me = self.player_entity_for("minecraft:effects_changed");
        self.trigger("minecraft:effects_changed", move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            let effects = c["effects"].is_null()
                || adv::entity(
                    &serde_json::json!({ "minecraft:effects": c["effects"] }),
                    &me,
                    w,
                    me.position,
                );
            let source = c["source"].is_null()
                || source.as_ref().is_some_and(|s| {
                    let sctx = adv::Entities {
                        this: Some(s),
                        origin: me.position,
                        tool: None,
                        block_pos: None,
                    };
                    adv::conditions(&c["source"], &sctx, w)
                });
            adv::conditions(&c["player"], &pctx, w) && effects && source
        });
    }
    /// `ItemDurabilityTrigger.trigger` and `TriggerInstance.matches`: a player's
    /// item takes damage (`ItemStack.applyDamage`), `stack` as it is before the
    /// damage and `new_damage` the unclamped damage value it is about to get.
    /// `durability` tests `maxDamage - newDamage`, `delta` tests
    /// `damageValue - newDamage`.
    pub(super) fn trigger_item_durability(&mut self, stack: &ItemStack, new_damage: i32) {
        if self.remote.is_some() || self.no_player_here() {
            return;
        }
        let me = self.player_entity_for("minecraft:item_durability_changed");
        let item = item_view(stack, &self.items().component_defaults);
        let max = match stack
            .data()
            .and_then(|data| data.other("minecraft:max_damage"))
        {
            Some(horizon_core::nbt::Tag::Int(value)) => i64::from(*value),
            _ => i64::from(
                self.res
                    .items()
                    .get(&stack.item)
                    .map_or(0, |i| i.max_damage),
            ),
        };
        // ItemStack.getDamageValue clamps to 0..=getMaxDamage.
        let damage = i64::from(stack.damage).clamp(0, max);
        let new_damage = i64::from(new_damage);
        self.trigger("minecraft:item_durability_changed", move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &pctx, w)
                && (c["item"].is_null() || adv::item(&c["item"], &item, w))
                && adv::range_i(&c["durability"], max - new_damage)
                && adv::range_i(&c["delta"], damage - new_damage)
        });
    }
    /// `ServerPlayer.updateUsingItem`: USING_ITEM for the item in use.
    pub(super) fn trigger_using_item(&mut self, stack: &ItemStack) {
        if self.remote.is_some() || self.no_player_here() {
            return;
        }
        let me = self.player_entity_for("minecraft:using_item");
        let it = item_view(stack, &self.items().component_defaults);
        self.trigger("minecraft:using_item", move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &pctx, w) && adv::item(&c["item"], &it, w)
        });
    }
    /// `UsedEnderEyeTrigger.trigger`: the player threw an eye of ender toward
    /// a structure `sqr_distance` (squared, horizontal) away.
    pub(super) fn trigger_used_ender_eye(&mut self, sqr_distance: f64) {
        if self.remote.is_some() || self.no_player_here() {
            return;
        }
        let me = self.player_entity_for("minecraft:used_ender_eye");
        self.trigger("minecraft:used_ender_eye", move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &pctx, w) && matches_sqr(&c["distance"], sqr_distance)
        });
    }
    /// The entity a 100 block ray from the eyes meets first, if no block is
    /// in the way (`ProjectileUtil.getEntityHitResult` over every entity but
    /// the player that is not a spectator, then `hasLineOfSight`).
    fn looking_at_entity(&self) -> Option<EntityView> {
        use super::commands::Target;
        use super::entity::{Entity as _, entity_lists_of, for_each_entity};
        use horizon_core::geometry::Aabb;
        let eye = self.eye_position()?;
        let dir = super::view_vector(self.yaw, self.pitch);
        let mut best: Option<(Target, f64)> = None;
        let mut offer = |t: Option<Target>, b: Aabb| {
            if let Some(t) = t
                && let Some(d) = super::ray_box(eye, dir, 100.0, b)
                && (d > 0.0
                    || !matches!(t, Target::Mob(id) if self.mobs.iter().any(|m| m.id == id && !super::pick_entity::mob_can_be_picked_from_inside(m))))
                && best.is_none_or(|(_, bd)| d < bd)
            {
                best = Some((t, d));
            }
        };
        for_each_entity!(entity_lists_of!(self), e => {
            // `ProjectileUtil.getEntityHitResult`: `e -> !e.isSpectator()`.
            if !e.is_removed() && !e.is_spectator() {
                offer(e.selector_target(), e.bounds());
            }
        });
        let aabb = |(l, h): ([f64; 3], [f64; 3])| {
            Aabb::new(Vec3::new(l[0], l[1], l[2]), Vec3::new(h[0], h[1], h[2]))
        };
        for f in self.item_frames.iter() {
            offer(Some(Target::Frame(f.id)), aabb(f.bounds()));
        }
        for p in self.paintings.iter() {
            offer(Some(Target::Painting(p.id)), aabb(p.bounds()));
        }
        for c in self.crystals.iter() {
            offer(Some(Target::Crystal(c.id)), c.bounds());
        }
        let (t, _) = best?;
        // `LivingEntity.hasLineOfSight`: eye to the target's eye height,
        // `ClipContext.Block.COLLIDER`, no fluids, within 128 blocks.
        let at = self.target_position(t)?;
        let from = Vec3::new(eye[0], eye[1], eye[2]);
        let to = Vec3::new(at[0], at[1] + self.target_eye_height(t), at[2]);
        let world = self.mob_world_base(&[]);
        let clear = to.distance(from) <= 128.0 && world.clear_between(from, to, false);
        if !clear {
            return None;
        }
        Some(match t {
            Target::Mob(id) => self.mob_entity(self.mobs.iter().find(|m| m.id == id)?),
            Target::Boat(_) => self.object_entity(t),
            other => self.entity_view_of(other),
        })
    }
    /// `PlayerHurtEntityTrigger`: the player, the damage and the victim.
    pub(super) fn trigger_player_hurt_entity(
        &mut self,
        victim: &EntityView,
        damage: &adv::DamageView,
    ) {
        let me = self.player_entity_for("minecraft:player_hurt_entity");
        let (victim, damage) = (victim.clone(), damage.clone());
        self.trigger("minecraft:player_hurt_entity", move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            let vctx = adv::Entities {
                this: Some(&victim),
                ..pctx
            };
            adv::conditions(&c["player"], &pctx, w)
                && adv::damage(&c["damage"], &damage, w, me.position)
                && adv::conditions(&c["entity"], &vctx, w)
        });
    }
    /// The player's hit on `victim` as `LivingEntity.hurtServer` reports it:
    /// `kind` damage of `amount` from `direct` (the player's own hand when
    /// `None`), nothing blocked.
    pub(super) fn player_hit(
        &mut self,
        victim: &EntityView,
        kind: &str,
        direct: Option<EntityView>,
        amount: f32,
    ) {
        let me = self.player_entity_for("minecraft:player_hurt_entity");
        self.trigger_player_hurt_entity(
            victim,
            &adv::DamageView {
                kind: kind.to_owned(),
                is_direct: direct.is_none(),
                direct: direct.or_else(|| Some(me.clone())),
                source: Some(me),
                original: amount,
                actual: amount,
                blocked: false,
            },
        );
    }
    /// `EntityHurtPlayerTrigger`: the player and the damage it took.
    /// `effects` is the player's effects at the hurt, stashed with a known
    /// view: a hit that applies an effect afterwards must not satisfy a
    /// predicate requiring it.
    pub(super) fn trigger_entity_hurt_player(
        &mut self,
        damage: &adv::DamageView,
        effects: Option<&[adv::EffectView]>,
    ) {
        let mut me = self.player_entity_for("minecraft:entity_hurt_player");
        if let Some(effects) = effects {
            me.effects = effects.to_vec();
        }
        let damage = damage.clone();
        self.trigger("minecraft:entity_hurt_player", move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &pctx, w)
                && adv::damage(&c["damage"], &damage, w, me.position)
        });
    }
    /// A player condition plus one item (`item` key).
    pub(super) fn trigger_item(&mut self, name: &str, stack: &ItemStack) {
        let me = self.player_entity_for(name);
        let it = item_view(stack, &self.items().component_defaults);
        self.trigger(name, move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &pctx, w) && adv::item(&c["item"], &it, w)
        });
    }
    pub(super) fn trigger_item_entity(
        &mut self,
        name: &str,
        stack: &ItemStack,
        target: &EntityView,
    ) {
        let me = self.player_entity_for(name);
        let it = item_view(stack, &self.items().component_defaults);
        self.trigger(name, |c, w| adv::item_entity(c, &me, target, &it, w));
    }
    /// `ServerPlayer.onItemPickup`: the player in place (the host, or the
    /// guest `as_guest` runs) picked up an item entity whose owner
    /// (`ItemEntity.getOwner`, the thrower) is `thrower`: the whole stack, or
    /// what is left after a partial take. An owner that is that player also
    /// fires `LivingEntity.onItemPickup` (the by-entity trigger); one that is
    /// gone, or another player, fires nothing here.
    pub(super) fn trigger_thrown_picked_up_by_player(
        &mut self,
        stack: &ItemStack,
        thrower: [i32; 4],
    ) {
        let target = if thrower == self.acting_uuid() {
            // The player is the entity of both triggers.
            let me = self.player_entity_for_any(&[
                "minecraft:thrown_item_picked_up_by_entity",
                "minecraft:thrown_item_picked_up_by_player",
            ]);
            self.trigger_item_entity("minecraft:thrown_item_picked_up_by_entity", stack, &me);
            me
        } else if let Some(id) = self.mob_by_uuid(thrower) {
            let Some(m) = self.mobs.iter().find(|m| m.id == id) else {
                return;
            };
            self.mob_entity(m)
        } else {
            return;
        };
        self.trigger_item_entity("minecraft:thrown_item_picked_up_by_player", stack, &target);
    }
    /// `ConstructBeaconTrigger`: the pyramid levels of the new beacon.
    pub(super) fn trigger_construct_beacon(&mut self, levels: i32) {
        let me = self.player_entity_for("minecraft:construct_beacon");
        self.trigger("minecraft:construct_beacon", move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &pctx, w) && adv::range_i(&c["level"], i64::from(levels))
        });
    }
    /// `EnchantedItemTrigger`: the enchanted item and the levels it cost.
    pub(super) fn trigger_enchanted_item(&mut self, stack: &ItemStack, levels: i32) {
        let me = self.player_entity_for("minecraft:enchanted_item");
        let it = item_view(stack, &self.items().component_defaults);
        self.trigger("minecraft:enchanted_item", move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &pctx, w)
                && adv::item(&c["item"], &it, w)
                && adv::range_i(&c["levels"], i64::from(levels))
        });
    }
    /// `BrewedPotionTrigger`: the potion contents of a stack taken from a
    /// brewing stand.
    pub(super) fn trigger_brewed_potion(&mut self, stack: &ItemStack) {
        let me = self.player_entity_for("minecraft:brewed_potion");
        let potion = stack.potion().map(str::to_owned);
        self.trigger("minecraft:brewed_potion", move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &pctx, w)
                && adv::potions(&c["potion"], potion.as_deref(), w)
        });
    }
    /// `TradeTrigger`: the villager and the item the trade gave.
    pub(super) fn trigger_trade(&mut self, villager: &EntityView, stack: &ItemStack) {
        let me = self.player_entity_for("minecraft:villager_trade");
        let villager = villager.clone();
        let it = item_view(stack, &self.items().component_defaults);
        self.trigger("minecraft:villager_trade", move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            let vctx = adv::Entities {
                this: Some(&villager),
                ..pctx
            };
            adv::conditions(&c["player"], &pctx, w)
                && adv::conditions(&c["villager"], &vctx, w)
                && adv::item(&c["item"], &it, w)
        });
    }
    /// `FishingRodHookedTrigger`: the rod, what the hook is in (or the hook)
    /// and the items it caught. `hooked_stack` is the stack of a hooked
    /// `ItemEntity`: `TriggerInstance.matches` tests `item` against it as
    /// well as against the caught items.
    pub(super) fn trigger_fishing_rod_hooked(
        &mut self,
        rod: &ItemStack,
        hooked: &EntityView,
        hooked_stack: Option<&ItemStack>,
        items: &[ItemStack],
    ) {
        let me = self.player_entity_for("minecraft:fishing_rod_hooked");
        let rod = item_view(rod, &self.items().component_defaults);
        let hooked = hooked.clone();
        // `custom_data` projected: an empty compound is the actual absence, so
        // a `minecraft:custom_data` requirement fails on a stack without it.
        let items: Vec<ItemView> = hooked_stack
            .into_iter()
            .chain(items)
            .map(|stack| ItemView {
                custom_data: Some(horizon_core::nbt::Tag::Compound(
                    stack.custom_data().cloned().unwrap_or_default(),
                )),
                ..item_view(stack, &self.items().component_defaults)
            })
            .collect();
        self.trigger("minecraft:fishing_rod_hooked", move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            let ectx = adv::Entities {
                this: Some(&hooked),
                ..pctx
            };
            adv::conditions(&c["player"], &pctx, w)
                && adv::item(&c["rod"], &rod, w)
                && adv::conditions(&c["entity"], &ectx, w)
                && (c["item"].is_null() || items.iter().any(|i| adv::item(&c["item"], i, w)))
        });
    }
    /// `EnterBlockTrigger`: the block, its state properties and the player.
    pub(super) fn trigger_enter_block(&mut self, state: horizon_world::registry::BlockStateId) {
        let Some(definition) = self.pack.assets.registry.state(state).cloned() else {
            return;
        };
        let me = self.player_entity_for("minecraft:enter_block");
        self.trigger("minecraft:enter_block", move |c, w| {
            let block_ok = adv::id_matches(&c["blocks"], "block", &definition.name, w);
            let state_ok = c["state"]
                .as_object()
                .into_iter()
                .flatten()
                .all(|(k, v)| definition.properties.get(k).map(String::as_str) == v.as_str());
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            block_ok && state_ok && adv::conditions(&c["player"], &pctx, w)
        });
    }
    /// `SlideDownBlockTrigger`: match the actual block and its state.
    pub(super) fn trigger_honey_slide(&mut self, pos: [i32; 3]) {
        let me = self.player_entity_for("minecraft:slide_down_block");
        self.trigger("minecraft:slide_down_block", move |c, w| {
            let ctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &ctx, w) && adv::block(c, pos, w)
        });
    }
    /// The block-contact criteria of a tick's motion events
    /// (`ServerPlayer.onInsideBlock`, `HoneyBlock.entityInside`):
    /// `enter_block` for every block the player's pass was inside, and
    /// `slide_down_block` on the twentieth tick. Shared by the guest drain
    /// (`guest_body`) and the integrated owner's drain (`record_combat`), so
    /// both fire the same triggers once per event.
    pub(super) fn drain_motion_triggers(&mut self, events: &[horizon_client::motion::MotionEvent]) {
        for event in events {
            match event {
                horizon_client::motion::MotionEvent::EnterBlock { state } => {
                    self.trigger_enter_block(*state);
                }
                horizon_client::motion::MotionEvent::HoneySlide { pos, .. }
                    if self.world.game_time % 20 == 0 =>
                {
                    self.trigger_honey_slide([pos.x, pos.y, pos.z]);
                }
                _ => {}
            }
        }
    }
    /// `TargetBlockTrigger`: signal and projectile conditions are evaluated in
    /// the shooter's context, including distance from the shooter.
    pub(super) fn trigger_target_hit(&mut self, projectile: &EntityView, strength: i32) {
        let me = self.player_entity_for("minecraft:target_hit");
        let projectile = projectile.clone();
        self.trigger("minecraft:target_hit", move |c, w| {
            let player = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            let target = adv::Entities {
                this: Some(&projectile),
                ..player
            };
            adv::conditions(&c["player"], &player, w)
                && adv::range_i(&c["signal_strength"], i64::from(strength))
                && adv::conditions(&c["projectile"], &target, w)
        });
    }
    /// `ItemUsedOnLocationTrigger` (placed_block, item_used_on_block).
    pub(super) fn trigger_block(&mut self, name: &str, pos: [i32; 3], stack: &ItemStack) {
        self.trigger_block_use(name, pos, Some(stack));
    }
    /// `DefaultBlockInteractionTrigger` (default_block_use): the player, and
    /// the block's `BLOCK_USE` context at its centre, with no tool.
    pub(super) fn trigger_default_block_use(&mut self, pos: [i32; 3]) {
        self.trigger_block_use("minecraft:default_block_use", pos, None);
    }
    /// `AnyBlockInteractionTrigger` (any_block_use): the player, and the
    /// block's `ADVANCEMENT_LOCATION` context at its centre with the original
    /// stack and its in-place edits, as documented on `Game::finish_block_use`.
    pub(super) fn trigger_any_block_use(&mut self, pos: [i32; 3], stack: &ItemStack) {
        self.trigger_block_use("minecraft:any_block_use", pos, Some(stack));
    }
    fn trigger_block_use(&mut self, name: &str, pos: [i32; 3], stack: Option<&ItemStack>) {
        #[cfg(test)]
        crate::game::block_use_completion_tests::record(name, stack);
        let me = self.player_entity_for(name);
        let it = stack.map(|s| item_view(s, &self.items().component_defaults));
        self.trigger(name, move |c, w| {
            adv::used_on_block(c, &me, pos, it.as_ref(), w)
        });
    }
    /// `LightningStrikeTrigger`: the bolt, and the mobs around it that it did
    /// not hit (`bystander`), each tested from this player's position.
    pub(super) fn trigger_lightning_strike(&mut self, bolt: &EntityView, viewers: &[EntityView]) {
        let me = self.player_entity_for("minecraft:lightning_strike");
        let (bolt, viewers) = (bolt.clone(), viewers.to_vec());
        self.trigger("minecraft:lightning_strike", move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            let bctx = adv::Entities {
                this: Some(&bolt),
                ..pctx
            };
            adv::conditions(&c["player"], &pctx, w)
                && adv::conditions(&c["lightning"], &bctx, w)
                && (c["bystander"].is_null()
                    || viewers.iter().any(|v| {
                        adv::conditions(
                            &c["bystander"],
                            &adv::Entities {
                                this: Some(v),
                                ..pctx
                            },
                            w,
                        )
                    }))
        });
    }
    /// `ChanneledLightningTrigger`: each victim condition matched by some
    /// mob the bolt hit, from the player who channelled it.
    pub(super) fn trigger_channeled_lightning(&mut self, victims: &[EntityView]) {
        let me = self.player_entity_for("minecraft:channeled_lightning");
        let victims = victims.to_vec();
        self.trigger("minecraft:channeled_lightning", move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &pctx, w)
                && c["victims"].as_array().into_iter().flatten().all(|want| {
                    victims.iter().any(|v| {
                        adv::conditions(
                            want,
                            &adv::Entities {
                                this: Some(v),
                                ..pctx
                            },
                            w,
                        )
                    })
                })
        });
    }
    /// `SpearMobsTrigger`: the living entities the spear stabbed in this use.
    pub(super) fn trigger_spear_mobs(&mut self, stabbed: usize) {
        let me = self.player_entity_for("minecraft:spear_mobs");
        self.trigger("minecraft:spear_mobs", move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &pctx, w)
                && c["count"].as_u64().is_none_or(|n| stabbed as u64 >= n)
        });
    }
    /// `BeeNestDestroyedTrigger`: the nest's block state, the tool that broke
    /// it and the bees left inside.
    pub(super) fn trigger_bee_nest_destroyed(
        &mut self,
        state: horizon_world::registry::BlockStateId,
        tool: Option<&ItemStack>,
        bees: i64,
    ) {
        let Some(definition) = self.pack.assets.registry.state(state).cloned() else {
            return;
        };
        let me = self.player_entity_for("minecraft:bee_nest_destroyed");
        let tool = tool
            .map(|s| item_view(s, &self.items().component_defaults))
            .unwrap_or_default();
        self.trigger("minecraft:bee_nest_destroyed", move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            let state_ok = c["state"]
                .as_object()
                .into_iter()
                .flatten()
                .all(|(k, v)| definition.properties.get(k).map(String::as_str) == v.as_str());
            adv::id_matches(&c["blocks"], "block", &definition.name, w)
                && state_ok
                && adv::item(&c["item"], &tool, w)
                && adv::range_i(&c["num_bees_inside"], bees)
                && adv::conditions(&c["player"], &pctx, w)
        });
    }
    /// `Entity.startRiding`'s `sendEventAndTriggers`: `START_RIDING_TRIGGER`
    /// for every `ServerPlayer` in `entityToRide.getIndirectPassengersStream()`.
    pub(super) fn trigger_started_riding(&mut self, vehicle: u32) {
        let mounts: Vec<(u32, Option<u32>)> =
            self.mobs.iter().map(|m| (m.id, m.extra.mount)).collect();
        let aboard = super::boarding::passenger_vehicles(vehicle, &mounts);
        self.for_each_player(|g| {
            if g.riding.is_some_and(|v| aboard.contains(&v)) {
                g.trigger_player("minecraft:started_riding");
            }
        });
    }
    /// A trigger with only the player condition (slept_in_bed, started_riding).
    pub(super) fn trigger_player(&mut self, name: &str) {
        let me = self.player_entity_for(name);
        self.trigger(name, move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &pctx, w)
        });
    }
    /// `RecipeCraftedTrigger`: the recipe and the stacks that went into it, for
    /// `recipe_crafted` (`ServerPlayer.triggerRecipeCrafted`) and
    /// `crafter_recipe_crafted`; an empty slot is air.
    pub(super) fn trigger_recipe_crafted(
        &mut self,
        trigger: &str,
        recipe: &str,
        ingredients: &[Option<ItemStack>],
    ) {
        let me = self.player_entity_for(trigger);
        let defaults = &self.items().component_defaults;
        let used: Vec<ItemView> = ingredients
            .iter()
            .map(|s| {
                s.as_ref().map_or_else(
                    || ItemView {
                        id: "minecraft:air".to_owned(),
                        ..Default::default()
                    },
                    |s| item_view(s, defaults),
                )
            })
            .collect();
        let recipe = recipe.to_owned();
        self.trigger(trigger, move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &pctx, w) && adv::recipe_crafted(c, &recipe, &used, w)
        });
    }
    /// `LootTableTrigger`: a container's loot table unpacked for this player
    /// (`RandomizableContainer.unpackLootTable`).
    pub(super) fn trigger_loot_table(&mut self, table: &str) {
        let me = self.player_entity_for("minecraft:player_generates_container_loot");
        let table = table.to_owned();
        self.trigger("minecraft:player_generates_container_loot", move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &pctx, w)
                && adv::id_matches(&c["loot_tables"], "loot_table", &table, w)
        });
    }
    /// `BredAnimalsTrigger`.
    pub(super) fn trigger_bred(
        &mut self,
        parent: &EntityView,
        partner: &EntityView,
        child: Option<&EntityView>,
    ) {
        let me = self.player_entity_for("minecraft:bred_animals");
        let (parent, partner, child) = (parent.clone(), partner.clone(), child.cloned());
        self.trigger("minecraft:bred_animals", move |c, w| {
            adv::bred_animals(c, &me, [&parent, &partner], child.as_ref(), w)
        });
    }
    /// `ChangeDimensionTrigger`, and `ServerPlayer.enteredNetherPosition`: the
    /// Overworld position the player went into the Nether from (`at`) is kept
    /// for the way back, and any other trip drops it.
    pub(super) fn trigger_dimension(&mut self, from: Dim, to: Dim, at: [f64; 3]) {
        self.trigger_changed_dimension(from, to);
        if from == Dim::Overworld && to == Dim::Nether {
            self.adv.marks.nether = Some(at);
        } else if !(from == Dim::Nether && to == Dim::Overworld) {
            self.adv.marks.nether = None;
        }
    }
    /// `CriteriaTriggers.CHANGED_DIMENSION` alone, without the
    /// `enteredNetherPosition` bookkeeping of
    /// `ServerPlayer.triggerDimensionChangeTriggers`: a respawn after the
    /// credits triggers the criterion (`END` → `OVERWORLD`, whatever level
    /// the point is in) and leaves that position as it is.
    pub(super) fn trigger_changed_dimension(&mut self, from: Dim, to: Dim) {
        let me = self.player_entity_for("minecraft:changed_dimension");
        let (from_id, to_id) = (from.id().to_owned(), to.id().to_owned());
        self.trigger("minecraft:changed_dimension", move |c, w| {
            adv::changed_dimension(c, &me, &from_id, &to_id, w)
        });
    }
}
