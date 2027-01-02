// Included in advancements/mod.rs to preserve its existing module scope.

pub(super) fn item_view(
    s: &ItemStack,
    defaults: &std::collections::HashMap<String, horizon_core::nbt::Compound>,
) -> ItemView {
    let prototype = defaults.get(&*s.item);
    ItemView::of(
        s,
        prototype.map(|c| horizon_core::nbt::Tag::Compound(c.clone())),
    )
}
/// An item in a numbered slot, with the stack's custom data so
/// `ItemPredicate`'s `custom_data` tests as it does on mob equipment.
pub(super) fn slot_item_view(
    s: &ItemStack,
    defaults: &std::collections::HashMap<String, horizon_core::nbt::Compound>,
) -> ItemView {
    let mut view = item_view(s, defaults);
    view.custom_data = Some(horizon_core::nbt::Tag::Compound(
        s.custom_data().cloned().unwrap_or_default(),
    ));
    view
}
/// `ItemStack.EMPTY` as predicates see it: item `minecraft:air`, count 0.
pub(super) fn empty_item_view() -> ItemView {
    ItemView {
        id: "minecraft:air".into(),
        // No custom data, as a known fact: `custom_data` predicates test it.
        custom_data: Some(horizon_core::nbt::Tag::Compound(Default::default())),
        ..Default::default()
    }
}
/// `Player.getSlot` for the slots this view can supply: the main inventory
/// (0..36), the equipment slots (98, 99, 100..103, 105, 106), the carried
/// stack (499) and the inventory menu's 2x2 crafting grid (500..504). The
/// ender chest (200..227) and an open table's 3x3 grid are not projected.
pub(super) fn player_slot_map(
    inventory: &[Option<ItemStack>],
    selected: usize,
    armor: &[Option<ItemStack>; 4],
    offhand: &Option<ItemStack>,
    carried: &Option<ItemStack>,
    craft_grid: &[Option<ItemStack>],
    craft_size: usize,
    defaults: &std::collections::HashMap<String, horizon_core::nbt::Compound>,
) -> BTreeMap<i32, ItemView> {
    let mut slots = BTreeMap::new();
    let empty = empty_item_view;
    let slot = |s: &ItemStack| slot_item_view(s, defaults);
    for (i, stack) in inventory.iter().take(36).enumerate() {
        slots.insert(i as i32, stack.as_ref().map_or_else(empty, slot));
    }
    let held = inventory.get(selected).and_then(Option::as_ref);
    let mut put = |id: i32, stack: Option<&ItemStack>| {
        slots.insert(id, stack.map_or_else(empty, slot));
    };
    put(98, held);
    put(99, offhand.as_ref());
    put(100, armor[3].as_ref());
    put(101, armor[2].as_ref());
    put(102, armor[1].as_ref());
    put(103, armor[0].as_ref());
    put(105, None);
    put(106, None);
    put(499, carried.as_ref());
    if craft_size == 2 {
        for i in 0..4 {
            put(500 + i, craft_grid.get(i as usize).and_then(Option::as_ref));
        }
    }
    slots
}
/// What a player holds and wears, in the order `EntityView::equipment` keeps:
/// the hands, then head to feet. An empty slot holds `ItemStack.EMPTY`
/// (`LivingEntity.getItemBySlot`), which a predicate can ask for.
fn worn_views(
    held: Option<&ItemStack>,
    offhand: Option<&ItemStack>,
    armor: &[Option<ItemStack>; 4],
    defaults: &std::collections::HashMap<String, horizon_core::nbt::Compound>,
) -> [Option<ItemView>; 7] {
    let mut views: [Option<ItemView>; 7] = Default::default();
    let worn = armor.iter().map(Option::as_ref);
    for (view, stack) in views
        .iter_mut()
        .zip([held, offhand].into_iter().chain(worn))
    {
        let stack = stack.map_or_else(empty_item_view, |s| item_view(s, defaults));
        *view = Some(stack);
    }
    views
}
/// A player's body slot, `EntityView::equipment`'s last, as [`worn_views`] shows the others.
fn body_view(
    equipment: &horizon_items::equipment::Equipment,
    defaults: &std::collections::HashMap<String, horizon_core::nbt::Compound>,
) -> ItemView {
    equipment
        .get(horizon_items::equipment::BODY)
        .map_or_else(empty_item_view, |s| item_view(s, defaults))
}
/// A player's active effects as `EntityPredicate` sees them.
fn effect_views(effects: &horizon_client::effects::PlayerEffects) -> Vec<adv::EffectView> {
    let view = |e: &horizon_client::effects::EffectInstance| adv::EffectView {
        id: horizon_client::brewing::namespaced(e.id).to_owned(),
        amplifier: e.amplifier,
        duration: e.duration,
        ambient: e.ambient,
        visible: e.visible,
    };
    effects.list.iter().map(view).collect()
}

/// A player's 41 slots in `Inventory` numbering, for
/// `native_player_inventory_changed`: the main inventory (0..36), the armour
/// feet to head (36..40; `armor` holds it head first), the off hand (40).
pub(super) fn inventory_slots(
    inventory: &[Option<ItemStack>],
    armor: &[Option<ItemStack>; 4],
    offhand: &Option<ItemStack>,
) -> Vec<Option<ItemStack>> {
    let mut slots: Vec<Option<ItemStack>> = inventory.iter().take(36).cloned().collect();
    slots.resize(36, None);
    slots.extend(armor.iter().rev().cloned());
    slots.push(offhand.clone());
    slots
}

impl Game<'_> {
    /// The predicate view of a command target, with what it rides (`Entity.getVehicle`).
    pub(super) fn entity_view_of(&self, t: super::commands::Target) -> EntityView {
        self.mounted_view_of(t, true, true)
    }
    /// [`Self::entity_view_of`] with its vehicle and its passengers only where they are asked
    /// for: every one of a vehicle's passengers would read all the others.
    fn mounted_view_of(
        &self,
        t: super::commands::Target,
        vehicle: bool,
        passengers: bool,
    ) -> EntityView {
        let mut view = self.unmounted_view_of(t, passengers);
        if vehicle && let Some(vehicle) = self.passenger_vehicle_target(t) {
            let vehicle = self.mounted_view_of(vehicle, true, passengers);
            if !vehicle.kind.is_empty() {
                view.vehicle = Some(Box::new(vehicle));
            }
        }
        view
    }
    /// [`Self::entity_view_of`] without the vehicle, which a passenger's view leaves out: its
    /// vehicle is the entity whose passengers are being read.
    fn unmounted_view_of(&self, t: super::commands::Target, passengers: bool) -> EntityView {
        use super::commands::Target;
        let mut view = match t {
            _ if let Some(left) = self.left_entity(t) => self.left_entity_view(left),
            Target::Player => self.player_snapshot(true, true, false),
            Target::Mob(id) => self
                .mobs
                .iter()
                .find(|m| m.id == id)
                .map(|m| self.mob_entity(m))
                .unwrap_or_default(),
            // A server's player: what its last `ServerboundPlayerInputPacket`
            // held (shift 32) and its game mode.
            Target::Guest(conn) if self.command_guest(conn).is_some() => {
                let g = self.command_guest(conn).expect("checked");
                // The server's own body of the player, for the `EntityFlagsPredicate` reads it answers:
                // `isOnFire` (its fire ticks: players are not fire immune), `isSwimming` (the shared flag
                // `updateSwimming` sets) and `isInWater` (`wasTouchingWater`).
                let body = g.motion.as_deref();
                let defaults = &self.items().component_defaults;
                // While their turn is open, or was cut short, the record holds an outer
                // player's belongings (`enter_guest_at`): none are shown for theirs.
                let own = !self.lan_guest_swaps.contains(&conn)
                    && !self.lan_interrupted_turns.contains(&conn);
                let (equipment, effects, slots) = if own {
                    let mut equipment = worn_views(
                        g.inventory.get(g.selected).and_then(Option::as_ref),
                        g.offhand.as_ref(),
                        &g.armor,
                        defaults,
                    );
                    equipment[6] = Some(body_view(&g.equipment, defaults));
                    (
                        equipment,
                        effect_views(&g.effects),
                        player_slot_map(
                            &g.inventory,
                            g.selected,
                            &g.armor,
                            &g.offhand,
                            &g.carried,
                            &g.craft_grid,
                            2,
                            defaults,
                        ),
                    )
                } else {
                    Default::default()
                };
                EntityView {
                    kind: self.target_type(t),
                    position: g.position,
                    on_fire: body.is_some_and(|p| p.fire_ticks > 0),
                    sneaking: g.sneaking,
                    input: adv::InputView::from_flags(g.input),
                    sprinting: g.sprinting,
                    swimming: body.is_some_and(|p| p.swimming),
                    // `Abilities.flying`: the guest's own, as the client's toggle and the mods left it (the
                    // body's copy catches up only at its next turn).
                    flying: g.abilities.flying,
                    // `Entity.onGround`, as the player's last move set it.
                    on_ground: g.on_ground,
                    in_water: body.is_some_and(|p| p.fluids.was_touching_water),
                    fall_flying: g.fall_flying,
                    tick_count: Some(g.ticks as i32),
                    team: self
                        .score
                        .board
                        .players_team(&g.name)
                        .map(|t| t.name.clone()),
                    gamemode: Some(
                        match g.game_mode {
                            1 => "creative",
                            2 => "adventure",
                            3 => "spectator",
                            _ => "survival",
                        }
                        .to_owned(),
                    ),
                    equipment,
                    effects,
                    slots,
                    ..EntityView::default()
                }
            }
            other => self.object_entity(other),
        };
        if passengers && let Some(id) = super::native_entities::target_id(t) {
            view.passengers = self.passenger_views(id);
        }
        view.entity_tags = Some(self.tags_of(t).into_iter().collect());
        view.custom_data = self.custom_data_of(t);
        view
    }
    /// A `ContextAwarePredicate` for `this` at `origin`.
    pub(super) fn conditions_hold(
        &self,
        v: &Value,
        this: Option<&EntityView>,
        origin: [f64; 3],
    ) -> bool {
        adv::conditions(
            v,
            &adv::Entities {
                this,
                origin,
                tool: None,
                block_pos: None,
            },
            &View(self),
        )
    }
    /// `ExecuteCommand.checkCustomPredicate`: no seed/sequence override;
    /// reached literal chance leaves use this active level's random source.
    pub(super) fn command_conditions_hold(
        &mut self,
        v: &Value,
        this: Option<&EntityView>,
        origin: [f64; 3],
    ) -> bool {
        let ctx = adv::Entities {
            this,
            origin,
            tool: None,
            block_pos: None,
        };
        // An invalid reference anywhere fails the whole tree, even under an inversion.
        if !adv::references_valid(v, &View(self)) {
            return false;
        }
        adv::conditions_with(v, &ctx, &mut |leaf, ctx| {
            adv::literal_random_chance(leaf, &mut || self.world.random.next_float())
                .unwrap_or_else(|| adv::conditions(leaf, ctx, &View(self)))
        })
    }
    /// [`Self::entity_view_of`] for testing `predicate` (a predicate, a list
    /// of conditions or an item modifier): the player with the level,
    /// statistics, advancements and recipes it may ask for, the entity with
    /// its vehicle and passengers likewise, and nothing copied when it asks
    /// for none.
    pub(super) fn entity_view_asked(
        &self,
        t: super::commands::Target,
        predicate: &Value,
    ) -> EntityView {
        self.entity_view_asking(t, adv::facts_asked_in(predicate))
    }
    /// [`Self::entity_view_asked`] with the entity's saved compound when `predicate` may test
    /// `nbt` (`NbtPredicate.getEntityTagToCompare`), which takes `&mut self` to build.
    pub(super) fn command_entity_view(
        &mut self,
        t: super::commands::Target,
        predicate: &Value,
    ) -> EntityView {
        if let Some(view) = self.in_other_level(t, |g| g.command_entity_view(t, predicate)) {
            return view;
        }
        let mut view = self.entity_view_asked(t, predicate);
        if adv::nbt_asked_in(predicate) {
            view.nbt = self.command_target_nbt(t);
        }
        view
    }
    /// [`Self::entity_view_of`] with the player's records, the vehicle and the
    /// passengers `asked` names.
    pub(super) fn entity_view_asking(
        &self,
        t: super::commands::Target,
        asked: adv::FactsAsked,
    ) -> EntityView {
        use super::commands::Target;
        let mut view = self.mounted_view_of(t, asked.vehicle, asked.passengers);
        match t {
            Target::Player => view.player_facts = self.player_facts(asked),
            Target::Guest(conn) => view.player_facts = self.guest_facts(conn, asked),
            _ => {}
        }
        view
    }
    /// [`Self::player_facts`] of a server's player who is not in place
    /// (selectors leave out the one in place): its own records, kept on the
    /// hub while another acts.
    fn guest_facts(&self, conn: u32, asked: adv::FactsAsked) -> adv::PlayerFacts {
        let Some(host) = self.lan.as_ref() else {
            return adv::PlayerFacts::default();
        };
        let Some(g) = host
            .hub
            .guest(conn)
            .filter(|_| self.lan_acting != Some(conn))
        else {
            return adv::PlayerFacts::default();
        };
        let stats = (host.play.get(&conn).map(|p| &p.stats)).filter(|s| s.loaded);
        adv::PlayerFacts {
            level: asked.level.then_some(g.xp_level),
            // The guest's food as last written back from its body.
            food: Some((g.food, g.saturation)),
            stats: stats.filter(|_| asked.stats).map(|s| s.merged_values()),
            advancements: asked
                .advancements
                .then(|| (self.adv.tree.clone(), g.advancements.clone())),
            recipes: asked.recipes.then(|| g.recipe_book.recipes.clone()),
        }
    }
    /// The player's active effects as `EntityPredicate` sees them, at this
    /// moment. A hurt stashes these with its view so a predicate requiring
    /// an effect the hit applies only afterwards (a shulker bullet's
    /// levitation) does not grant on that hit: the trigger belongs inside
    /// `hurtServer`, before the post-hit effects.
    pub(in crate::game) fn player_effect_views(&self) -> Vec<adv::EffectView> {
        effect_views(&self.potions.effects)
    }
    /// [`Self::player_entity_looking`] for `trigger`'s criteria: what the player
    /// looks at, and its level, statistics, advancements and recipes, only
    /// when one of them may ask (a ray against every entity and copies of
    /// the player's records otherwise), and its compound only when one of
    /// them may test `nbt`.
    pub(super) fn player_entity_for(&mut self, trigger: &str) -> EntityView {
        let mut me = self.player_entity_for_any(&[trigger]);
        if self.adv.tree.may_test_nbt(trigger) {
            me.nbt = self.player_nbt();
        }
        me
    }
    /// [`Self::player_entity_for`] for the criteria of several triggers,
    /// without the player's compound (building it needs `&mut self`).
    pub(super) fn player_entity_for_any(&self, triggers: &[&str]) -> EntityView {
        let tree = &self.adv.tree;
        let mut me = self.player_entity_looking(
            triggers.iter().any(|t| tree.may_look(t)),
            triggers.iter().any(|t| tree.may_test_slots(t)),
        );
        let asked = (triggers.iter()).fold(adv::FactsAsked::default(), |all, t| {
            all.or(tree.player_facts_asked(t))
        });
        me.player_facts = self.player_facts(asked);
        if triggers.iter().any(|t| tree.may_test_scores(t)) {
            me.scores = Some(self.known_scores(super::commands::Target::Player));
        }
        me
    }
    /// `Scoreboard.getPlayerScoreInfo` of `t` for every objective, for
    /// `EntityHasScoreCondition`: its holder is the player's name or the
    /// entity's UUID text, as `/scoreboard` writes it. An entity that was
    /// never given a UUID has no scores under any holder.
    pub(in crate::game) fn known_scores(
        &self,
        t: super::commands::Target,
    ) -> BTreeMap<String, i32> {
        use super::commands::Target;
        let holder = match t {
            Target::Player => Some(self.acting_player_name().to_owned()),
            Target::Mob(id) => self
                .try_known_resident_entity_uuid_at(self.dim.key(), id)
                .or_else(|| self.persist.uuids.get(&id).copied())
                .map(horizon_client::save::uuid_text),
            _ => None,
        };
        holder.map_or_else(BTreeMap::new, |holder| self.holder_scores(&holder))
    }
    /// The score `holder` has in each objective that has one.
    pub(in crate::game) fn holder_scores(&self, holder: &str) -> BTreeMap<String, i32> {
        let scores = self.score.board.holder_scores(holder).into_iter();
        scores
            .map(|(objective, value)| (objective.name.clone(), value))
            .collect()
    }
    /// The player's level, statistics, advancements and recipes that
    /// `asked` names, and its food, for `PlayerPredicate`; records not
    /// loaded stay `None`.
    fn player_facts(&self, asked: adv::FactsAsked) -> adv::PlayerFacts {
        let Some(p) = self.player.as_ref() else {
            return adv::PlayerFacts::default();
        };
        adv::PlayerFacts {
            level: asked.level.then_some(self.experience.level),
            // `ServerPlayer.getFoodData`, read by every player predicate:
            // two numbers, so always filled.
            food: Some((p.health.food.food, p.health.food.saturation)),
            stats: (asked.stats && self.stats.loaded).then(|| self.stats.merged_values()),
            advancements: (asked.advancements && self.adv.loaded)
                .then(|| (self.adv.tree.clone(), self.adv.progress.clone())),
            recipes: asked
                .recipes
                .then(|| self.level.recipe_book.recipes.clone()),
        }
    }
    /// The player as predicates see it, with what it looks at when `looking`
    /// and its numbered slots when a criterion may ask.
    pub(super) fn player_entity_looking(&self, looking: bool, slots_asked: bool) -> EntityView {
        self.player_snapshot(looking, slots_asked, true)
    }
    /// [`Self::player_entity_looking`], with its vehicle only when `mounted`.
    fn player_snapshot(&self, looking: bool, slots_asked: bool, mounted: bool) -> EntityView {
        use super::commands::Target;
        let Some(p) = self.player.as_ref() else {
            return EntityView::default();
        };
        let defaults = &self.items().component_defaults;
        // `EquipmentSlot.MAINHAND` is the selected slot, whichever hand acts.
        let main = self.inventory.get(self.selected).and_then(Option::as_ref);
        let mut eq = worn_views(main, self.offhand.as_ref(), &self.armor, defaults);
        eq[6] = Some(body_view(&self.equipment, defaults));
        let vehicle = self.riding.and_then(|id| {
            if !mounted {
                return None;
            }
            self.mobs
                .iter()
                .find(|m| m.id == id)
                .map(|m| Box::new(self.mob_entity(m)))
                .or_else(|| {
                    self.boats
                        .iter()
                        .find(|b| b.id == id)
                        .map(|b| Box::new(self.object_entity(Target::Boat(b.id))))
                })
                .or_else(|| {
                    let cart = self.carts.iter().find(|c| c.id == id)?;
                    Some(Box::new(self.object_entity(Target::Cart(cart.id))))
                })
                .or_else(|| {
                    let target = self.level_entity(id as i32)?;
                    Some(Box::new(self.unmounted_view_of(target, true)))
                })
        });
        let slots = slots_asked.then(|| {
            player_slot_map(
                &self.inventory,
                self.selected,
                &self.armor,
                &self.offhand,
                &self.carried,
                &self.craft_grid,
                self.craft_size,
                &self.items().component_defaults,
            )
        });
        let known = self.known_player_movement();
        EntityView {
            // `ServerPlayer.getKnownMovement`: what its client moved this
            // tick, or its vehicle's when it does not steer it.
            movement: Some(adv::MovementView {
                per_tick: [known.x, known.y, known.z],
                fall_distance: p.fall_distance,
            }),
            kind: "minecraft:player".into(),
            position: [p.position.x, p.position.y, p.position.z],
            // Entity.isOnFire on a server: remainingFireTicks (players aren't fire immune).
            on_fire: p.fire_ticks > 0,
            sneaking: p.pose == horizon_client::pose::Pose::Crouching,
            // Input: the held keys, as `ServerboundPlayerInputPacket` sends
            // them (`Input.shift` being the sneak key).
            input: self.player_input(),
            sprinting: p.sprinting,
            swimming: p.pose == horizon_client::pose::Pose::Swimming,
            flying: p.flying,
            on_ground: p.ground.on_ground,
            supporting_block: p.ground.supporting_block.map(|b| [b.x, b.y, b.z]),
            in_water: p.fluids.was_touching_water,
            fall_flying: p.fall_flying,
            tick_count: Some(p.health.tick_count),
            equipment: eq,
            slots: slots.unwrap_or_default(),
            vehicle,
            effects: self.player_effect_views(),
            gamemode: Some(self.mode.name().to_owned()),
            team: self.player_team().map(|t| t.name.clone()),
            entity_tags: Some(
                self.tags_of(super::commands::Target::Player)
                    .into_iter()
                    .collect(),
            ),
            custom_data: self.custom_data_of(super::commands::Target::Player),
            // Vanilla looks for it inside PlayerPredicate.matches whatever the
            // trigger; skipped for a trigger whose criteria can't ask.
            looking_at: looking
                .then(|| self.looking_at_entity().map(Box::new))
                .flatten(),
            ..Default::default()
        }
    }
    /// The acting player's held inputs: the window player's held keys, or
    /// the acting guest's client-input flags while a guest acts (the keys
    /// left behind then hold only the guest's sneak, `turns.rs`).
    fn player_input(&self) -> adv::InputView {
        if let Some(conn) = self.lan_acting
            && let Some(host) = self.lan.as_ref()
            && let Some(g) = host.hub.guests.iter().find(|g| g.conn == conn)
        {
            return adv::InputView::from_flags(g.input);
        }
        adv::InputView {
            forward: self.keys.held(Action::Forward),
            backward: self.keys.held(Action::Back),
            left: self.keys.held(Action::Left),
            right: self.keys.held(Action::Right),
            jump: self.keys.held(Action::Jump),
            shift: self.keys.held(Action::Sneak),
            sprint: self.keys.held(Action::Sprint),
        }
    }
    /// The player as a passenger of the vehicle `id` (`Entity.getPassengers`), without what it
    /// looks at.
    fn rider_entity(&self, id: u32, slots_asked: bool) -> Option<EntityView> {
        self.player.as_ref().filter(|_| self.riding == Some(id))?;
        Some(self.player_snapshot(false, slots_asked, false))
    }
    /// The known movement of the player that sits first on `vehicle`
    /// (`getControllingPassenger() instanceof Player`): the acting player's,
    /// or that guest's. None when a mob or nobody sits first.
    fn controlling_movement(&self, vehicle: u32) -> Option<Vec3> {
        let &(_, first, player) = self.seated_passengers(vehicle).first()?;
        if !player {
            return None;
        }
        if first == self.lan_acting_entity.unwrap_or(0) {
            return Some(self.known_player_movement());
        }
        let guests = &self.lan.as_ref()?.hub.guests;
        let [x, y, z] = guests.find_entity(first as i32, |_| true)?.known_movement;
        Some(Vec3::new(x, y, z))
    }
    /// A boat as the predicates see it: its type, and its passengers (the
    /// mobs seated on it, then the player riding it). Its known movement is
    /// its driver's when a player drives it, else its own velocity
    /// (`Entity.getKnownMovement`).
    pub(super) fn boat_entity(&self, b: &super::boats::Boat) -> EntityView {
        let v = self.controlling_movement(b.id).unwrap_or(b.velocity);
        let movement = adv::MovementView {
            per_tick: [v.x, v.y, v.z],
            fall_distance: b.fall_distance,
        };
        EntityView {
            movement: Some(movement),
            kind: b.entity_type(),
            position: [b.position.x, b.position.y, b.position.z],
            on_ground: b.on_ground,
            supporting_block: b.support.supporting_block.map(|p| [p.x, p.y, p.z]),
            passengers: self
                .mobs
                .iter()
                .filter(|m| m.extra.mount == Some(b.id))
                .map(|m| self.mob_entity(m))
                .chain(self.rider_entity(b.id, false))
                .collect(),
            entity_tags: Some(
                self.tags_of(super::commands::Target::Boat(b.id))
                    .into_iter()
                    .collect(),
            ),
            custom_data: self.custom_data_of(super::commands::Target::Boat(b.id)),
            ..Default::default()
        }
    }
    /// A minecart as the predicates see it, with its passenger. A cart has no
    /// controlling passenger, so its known movement is its own velocity, which
    /// `OldMinecartBehavior.getKnownMovement` cuts to 0.4 along x and z.
    fn cart_entity(&self, c: &super::minecarts::Minecart) -> EntityView {
        let target = super::commands::Target::Cart(c.id);
        let limit = if self.minecart_improvements() {
            f64::INFINITY
        } else {
            0.4
        };
        let [x, z] = [c.velocity.x, c.velocity.z].map(|v| v.clamp(-limit, limit));
        EntityView {
            movement: Some(adv::MovementView {
                per_tick: [x, c.velocity.y, z],
                fall_distance: c.fall_distance,
            }),
            kind: self.target_type(target),
            position: [c.position.x, c.position.y, c.position.z],
            on_fire: self.cart_loaded_on_fire(c.id),
            on_ground: c.on_ground,
            in_water: c.in_water,
            tick_count: Some(c.tick_count),
            supporting_block: c.support.supporting_block.map(|p| [p.x, p.y, p.z]),
            passengers: self
                .mobs
                .iter()
                .filter(|m| m.extra.mount == Some(c.id))
                .map(|m| self.mob_entity(m))
                .chain(self.rider_entity(c.id, false))
                .collect(),
            entity_tags: Some(self.tags_of(target).into_iter().collect()),
            custom_data: self.custom_data_of(target),
            ..Default::default()
        }
    }
    /// A dropped item as the predicates see it.
    /// A projectile (an arrow, a thrown item, a fireball, a trident) as an
    /// entity predicate sees it: `kind` at `at`, with its compound from `nbt`
    /// (`NbtPredicate.getEntityTagToCompare`: the entity's `saveWithoutId`)
    /// only while a criterion may test `nbt`.
    pub(in crate::game) fn projectile_view(
        &mut self,
        kind: &str,
        at: Vec3,
        nbt: impl FnOnce(&mut Self) -> Option<horizon_core::nbt::Tag>,
    ) -> EntityView {
        let nbt = self.predicate_nbt(nbt);
        EntityView {
            kind: kind.into(),
            position: [at.x, at.y, at.z],
            nbt,
            ..Default::default()
        }
    }
    /// `nbt`'s compound for an entity predicate, made only while a criterion
    /// or a loot table may test `nbt`.
    pub(in crate::game) fn predicate_nbt(
        &mut self,
        nbt: impl FnOnce(&mut Self) -> Option<horizon_core::nbt::Tag>,
    ) -> Option<horizon_core::nbt::Tag> {
        // The tree decides whether any criterion tests `nbt`: load it first,
        // or the first hit after joining finds it empty and skips the compound.
        self.load_advancements();
        if self.adv.tree.tests_nbt() || self.loot_reads_nbt() {
            nbt(self)
        } else {
            None
        }
    }
    pub(super) fn item_entity_view(&self, e: &horizon_client::entities::ItemEntity) -> EntityView {
        EntityView {
            kind: "minecraft:item".into(),
            position: [e.position.x, e.position.y, e.position.z],
            on_ground: e.on_ground,
            supporting_block: e.support.supporting_block.map(|p| [p.x, p.y, p.z]),
            on_fire: e.fire_ticks > 0,
            in_water: e.was_touching_water,
            tick_count: Some(e.ticks as i32),
            entity_tags: Some(
                self.tags_of(super::commands::Target::Item(e.id))
                    .into_iter()
                    .collect(),
            ),
            custom_data: self.custom_data_of(super::commands::Target::Item(e.id)),
            ..Default::default()
        }
    }
    /// [`Self::mob_entity`] for a mob that has left its level: `Entity.setRemoved` takes its riders off.
    pub(super) fn removed_mob_entity(&self, m: &horizon_client::mobs::Mob) -> EntityView {
        let mut view = self.mob_entity(m);
        view.passengers.clear();
        if let Some(horizon_core::nbt::Tag::Compound(tag)) = &mut view.nbt {
            tag.remove(&"Passengers".into());
        }
        view
    }
    /// `Entity.get`: the mob's live custom-name component, type variants, colours
    /// and sound variant, alongside the other state the entity predicate asks for.
    pub(super) fn mob_entity(&self, m: &horizon_client::mobs::Mob) -> EntityView {
        // mainhand, offhand, head, chest, legs, feet. Built from the stored stacks, not
        // bare ids, so a removed or patched-over component on the held stack reads as
        // stored instead of as the item prototype (#25607 review).
        let defaults = &self.items().component_defaults;
        use horizon_client::mobs::finalize;
        let slot = |index: usize, id: Option<&str>| {
            finalize::item_stack(m, index)
                .map(|s| item_view(&s, defaults))
                .or_else(|| id.map(|id| item_view(&ItemStack::new(id, 1), defaults)))
        };
        let mut equipment: [Option<ItemView>; 7] = Default::default();
        equipment[0] = slot(finalize::MAINHAND, m.extra.main_hand_id());
        equipment[1] = slot(finalize::OFFHAND, m.extra.off_hand_id());
        equipment[2] = slot(finalize::HEAD, m.extra.head_id());
        equipment[3] = slot(
            finalize::CHEST,
            m.extra.slot_id(horizon_items::equipment::CHEST),
        );
        equipment[4] = slot(
            finalize::LEGS,
            m.extra.slot_id(horizon_items::equipment::LEGS),
        );
        equipment[5] = slot(
            finalize::FEET,
            m.extra.slot_id(horizon_items::equipment::FEET),
        );
        equipment[6] = m
            .extra
            .body_stack()
            .map(|s| item_view(s, &self.items().component_defaults));
        // Only the new snapshot is adopted; the existing view fields stay as
        // constructed above. Body and other view consumers stay unprojected.
        for (view, slot) in equipment[..6].iter_mut().zip([
            finalize::MAINHAND,
            finalize::OFFHAND,
            finalize::HEAD,
            finalize::CHEST,
            finalize::LEGS,
            finalize::FEET,
        ]) {
            if let Some(view) = view {
                let data = finalize::item_stack(m, slot)
                    .and_then(|stack| stack.custom_data().cloned())
                    .unwrap_or_default();
                view.custom_data = Some(horizon_core::nbt::Tag::Compound(data));
            }
        }
        // `LivingEntity.getItemBySlot`: an empty slot holds `ItemStack.EMPTY`.
        for view in &mut equipment {
            view.get_or_insert_with(empty_item_view);
        }
        // `LivingEntity.getSlot`: the hands, armour, body and saddle. The
        // view has all of them, so an empty one still counts as a real slot.
        let mut slots = BTreeMap::new();
        for (id, view) in [
            (98, &equipment[0]),
            (99, &equipment[1]),
            (100, &equipment[5]),
            (101, &equipment[4]),
            (102, &equipment[3]),
            (103, &equipment[2]),
            (105, &equipment[6]),
        ] {
            slots.insert(id, view.clone().unwrap_or_else(empty_item_view));
        }
        slots.insert(
            106,
            slot(
                horizon_items::equipment::SADDLE,
                m.extra.slot_id(horizon_items::equipment::SADDLE),
            )
            .unwrap_or_else(empty_item_view),
        );

        let passengers: Vec<EntityView> = self
            .mobs
            .iter()
            .filter(|r| r.extra.mount == Some(m.id))
            .map(|r| self.mob_entity(r))
            .chain(self.rider_entity(m.id, false))
            .collect();
        let nbt = self.adv.tree.tests_nbt().then(|| {
            let uuid = self.persist.uuids.get(&m.id).copied().unwrap_or_default();
            let raw = self.persist.raw.get(&m.id);
            let registry = Some(&self.pack.assets.registry);
            let mut tag = horizon_client::entity_nbt::mob_to_nbt(m, uuid, raw, registry, |other| {
                self.persist.uuid_of(other)
            });
            self.put_last_hurt_by_mob(m, &mut tag);
            self.put_leash(m, &mut tag);
            let riders = passengers.iter().filter_map(|r| r.nbt.clone()).collect();
            super::persist::add_passengers(&mut tag, riders);
            tag
        });
        // `Entity.getKnownMovement`: a living mount a player controls takes
        // that player's movement, any other its own (`getDeltaMovement`). A
        // mob that is itself a passenger keeps no movement view here.
        let movement = m.extra.mount.is_none().then(|| {
            let controlled = m.alive() && horizon_client::mobs::equine::controlled(m);
            let v = controlled
                .then(|| self.controlling_movement(m.id))
                .flatten()
                .unwrap_or(m.velocity);
            adv::MovementView {
                per_tick: [v.x, v.y, v.z],
                fall_distance: m.fall_distance,
            }
        });
        EntityView {
            movement,
            kind: m.kind.id.clone(),
            position: [m.position.x, m.position.y, m.position.z],
            on_fire: m.is_on_fire_by_type(),
            sneaking: m.is_crouching(),
            baby: m.is_baby(),
            on_ground: m.on_ground,
            supporting_block: m.supporting,
            in_water: m.fluids.in_water,
            fall_flying: m.extra.fall_flying,
            tick_count: Some(m.age as i32),
            equipment,
            slots,
            // LivingEntity.getActiveEffectsMap supplies the active predicate instances.
            effects: m
                .extra
                .effects
                .iter()
                .map(|effect| adv::EffectView {
                    id: horizon_client::brewing::namespaced(effect.id).to_owned(),
                    amplifier: effect.amplifier,
                    duration: effect.duration,
                    ambient: m.extra.ambient_effects.contains(&effect.id),
                    visible: !m.extra.hidden_effects.contains(&effect.id),
                })
                .collect(),
            sheep_sheared: (m.species() == horizon_client::mobs::Species::Sheep)
                .then_some(m.extra.sheared),
            // `AbstractCubeMob.getSize`; 0 is this codebase's "not sized"
            // sentinel, so an unknown size fails instead of inventing one.
            cube_size: (m.extra.size > 0
                && matches!(
                    m.species(),
                    horizon_client::mobs::Species::Slime
                        | horizon_client::mobs::Species::MagmaCube
                        | horizon_client::mobs::Species::SulfurCube
                ))
            .then_some(m.extra.size),
            raider: horizon_client::mobs::raider::is_raider(m.species()).then(|| adv::RaiderView {
                has_raid: horizon_client::mobs::raider::in_raid(m)
                    || horizon_client::mobs::raider::state(m).is_some_and(|s| s.raided),
                is_captain: horizon_client::mobs::raider::is_captain(m),
            }),
            // `Villager.getVillagerData().type()` (also ZombieVillager's
            // implicit `minecraft:villager/variant` component).
            variant: matches!(
                m.species(),
                horizon_client::mobs::Species::Villager
                    | horizon_client::mobs::Species::ZombieVillager
            )
            .then(|| {
                let table = horizon_client::mobs::render::VILLAGER_TYPES;
                format!(
                    "minecraft:{}",
                    table[m.extra.variant as usize % table.len()]
                )
            }),
            components: horizon_client::mobs::entity_components::reported(m)
                .into_iter()
                .map(|(id, value)| (id.to_owned(), value))
                .collect(),
            entity_tags: Some(
                self.tags_of(super::commands::Target::Mob(m.id))
                    .into_iter()
                    .collect(),
            ),
            custom_data: self.custom_data_of(super::commands::Target::Mob(m.id)),
            custom_name: m
                .custom_name_text
                .as_ref()
                .map(Text::component)
                .or_else(|| {
                    m.custom_name
                        .as_ref()
                        .map(|name| Text::literal(name.as_str()).component())
                }),
            passengers,
            targeted_entity: m.ai.target,
            nbt,
            team: self.mob_team_of(m).map(|t| t.name.clone()),
            scores: (self.adv.tree.tests_scores())
                .then(|| self.known_scores(super::commands::Target::Mob(m.id))),
            ..Default::default()
        }
    }
}
