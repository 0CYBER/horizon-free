// Fake player lifecycle, scoped actions, and fake-effect blocking.

/// Helpers for server mods, kept as stable as the hook points.
// Native mods use these; nothing in Horizon does.
#[allow(dead_code)]
impl Game<'_> {
    /// Create or retrieve a connectionless player for the level currently in place.
    pub(super) fn fake_player(
        &mut self,
        level: LevelRef,
        uuid: u128,
        name: &str,
    ) -> Option<PlayerRef> {
        if !self.level_in_place(level)
            || !self.lan_guest_swaps.is_empty()
            || !horizon_client::lan::conn::valid_name(name)
        {
            return None;
        }
        let epoch = self.native_lifecycle.epoch()?;
        if self
            .level
            .player_uuid
            .map(horizon_client::lan::playerdata::ints_uuid)
            == Some(uuid)
        {
            return None;
        }
        let host = self.lan.as_ref()?;
        if host
            .hub
            .guests
            .iter()
            .any(|g| g.uuid == uuid && g.participates_online())
        {
            return None;
        }
        if let Some(g) = host
            .hub
            .guests
            .iter()
            .find(|g| g.uuid == uuid && g.dimension == level.dimension_id())
        {
            return (g.name == name).then_some(mod_api::__private::game::player_ref(
                mod_api::EntityRef::new(epoch, g.entity_id as u32),
                uuid,
            ));
        }
        let id = self.next_entity.checked_add(1)?;
        let entity_id = id as i32;
        let motion = PlayerMotion::new(
            self.motion,
            horizon_core::geometry::Vec3::new(0.0, 0.0, 0.0),
        )
        .ok()?;
        let host = self.lan.as_mut()?;
        let conn = host.hub.lan.shared.next_id()?;
        let mut guest = Guest::connectionless(conn, uuid, name.into(), entity_id, [0.0; 3], motion);
        guest.dimension = level.dimension_id().into();
        host.hub.guests.push(guest);
        host.play
            .insert(conn, super::lan_actions::GuestPlay::default());
        self.next_entity = id;
        Some(mod_api::__private::game::player_ref(
            mod_api::EntityRef::new(epoch, id),
            uuid,
        ))
    }

    /// Discard state belonging to an already removed connectionless guest.
    pub(super) fn cleanup_fake_player(&mut self, host: &mut super::lan::LanHost, guest: &Guest) {
        host.play.remove(&guest.conn);
        host.forget_menus(guest.conn);
        host.poses.remove(&guest.conn);
        host.mob_players.retain(|_, conn| *conn != guest.conn);
        self.destroying.remove(&guest.entity_id);
        self.guest_combat.remove(&guest.conn);
    }

    /// Remove a fake without treating it as a disconnect or saving it.
    pub(super) fn player_remove_fake(&mut self, player: PlayerRef) -> bool {
        if self.native_lifecycle.epoch() != Some(player.fields().entity.epoch())
            || !self.lan_guest_swaps.is_empty()
        {
            return false;
        }
        self.with_lan_lifted(|game, host| {
            let index = host.hub.guests.iter().position(|g| {
                g.is_fake()
                    && g.uuid == player.fields().uuid
                    && g.entity_id as u32 == player.fields().entity.id()
                    && host
                        .hub
                        .holder_guest(g.uuid, &g.dimension)
                        .is_some_and(|owner| owner.conn == g.conn)
            });
            let Some(index) = index else {
                return false;
            };
            let guest = host.hub.guests.remove(index);
            game.cleanup_fake_player(host, &guest);
            true
        })
        .unwrap_or(false)
    }

    /// A fake player acts as a player does, through the game's own path for the action
    /// (`ServerGamePacketListenerImpl.handleUseItemOn` / `handleUseItem` / `handleInteract`'s
    /// ATTACK, and `ServerPlayerGameMode.destroyBlock`), as its packet would run it: reach,
    /// protection and the border, then the action. Once it runs, an effect a fake can't take
    /// part in (a menu, sleep, a ride, another dimension) is stopped where it would start, and
    /// the answer says which; the action's own side effects (the swing, the hooks before it,
    /// vanilla's result) have still happened then. The fake is found once, and its turn
    /// starts at that place in the list.
    pub(super) fn player_perform_action(
        &mut self,
        player: PlayerRef,
        action: PlayerAction,
    ) -> Result<ActionOutcome, ActionRefused> {
        let (gi, conn) = self.fake_action_actor(player, action)?;
        self.perform_fake_action(gi, conn, action)
    }

    /// A machine's one use on the persistent actor, with its private state put back even
    /// when the action refuses. Only the existing guest turn runs gameplay and its hooks.
    pub(super) fn player_perform_action_scoped(
        &mut self,
        player: PlayerRef,
        action: PlayerAction,
        setup: PlayerActionSetup,
    ) -> Result<ScopedActionResult, ActionRefused> {
        let (gi, conn) = self.fake_action_actor(player, action)?;
        if !setup.eye.iter().all(|v| v.is_finite())
            || !setup.yaw.is_finite()
            || !setup.pitch.is_finite()
        {
            return Err(ActionRefused::InvalidSetup);
        }
        let mut state = ScopedPlayerState::new(self.motion, self.items(), setup)?;
        let host = self.lan.as_mut().expect("validated fake's host");
        host.hub.guests.update(gi, |guest| state.swap(guest));
        let play = host
            .play
            .insert(conn, crate::game::lan_actions::GuestPlay::scoped());
        let menus = host.menus.insert(conn, Default::default());
        // A hook that panics during the action must not leave the fake on the scoped body: its
        // own body, inventory, menus and play state are put back before the panic goes on.
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.perform_fake_action(gi, conn, action)
        }));
        let host = self.lan.as_mut().expect("guest turns retain the host");
        let (held, other) = host.hub.guests.update(gi, |guest| {
            let held = guest
                .inventory
                .get_mut(guest.selected)
                .and_then(Option::take)
                .filter(|s| s.count > 0);
            let other: Vec<horizon_items::items::ItemStack> = guest
                .inventory
                .iter_mut()
                .chain([&mut guest.offhand, &mut guest.carried])
                .chain(guest.armor.iter_mut())
                .filter_map(Option::take)
                .filter(|s| s.count > 0)
                .collect();
            state.swap(guest);
            (held, other)
        });
        host.menus.remove(&conn);
        if let Some(menus) = menus {
            host.menus.insert(conn, menus);
        }
        host.play.remove(&conn);
        if let Some(play) = play {
            host.play.insert(conn, play);
        }
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(panic) => std::panic::resume_unwind(panic),
        };
        // `state` holds the scoped actor again. The action ran in the level in place, at the
        // scoped place, so a stack the API can't express is dropped there as an ordinary item
        // entity, outside any guest turn. It is subject to what any drop is: a mod's
        // `entity_join_level` veto discards it, it is saved only as its chunk is, and a spawn
        // hook that panics ends the loop before the stacks after it.
        let at = state.position;
        let mut kept = Vec::new();
        let held = api_stack_or_keep(held, &mut kept);
        let other = other
            .into_iter()
            .filter_map(|stack| api_stack_or_keep(Some(stack), &mut kept))
            .collect();
        for stack in kept {
            self.spawn_item_own(stack, at, 10);
        }
        outcome.map(|outcome| ScopedActionResult::new(outcome, held, other))
    }

    pub(super) fn player_set_fake_presence(
        &mut self,
        player: PlayerRef,
        presence: mod_api::FakePlayerPresence,
    ) -> Result<mod_api::FakePlayerPresence, ActionRefused> {
        let (index, _) = self.idle_fake_actor(player)?;
        let guests = &mut self.lan.as_mut().ok_or(ActionRefused::Stale)?.hub.guests;
        if guests[index].disconnect_pending || guests[index].dimension != self.dim.id() {
            return Err(ActionRefused::Stale);
        }
        Ok(guests.update(index, |g| std::mem::replace(&mut g.fake_presence, presence)))
    }

    /// Actions and presence changes require the same live, idle connectionless actor.
    fn idle_fake_actor(&self, player: PlayerRef) -> Result<(usize, u32), ActionRefused> {
        if self.native_lifecycle.epoch() != Some(player.fields().entity.epoch()) {
            return Err(ActionRefused::Stale);
        }
        let found = self.lan.as_ref().and_then(|host| {
            let index = host
                .hub
                .guests
                .identity_index(player.fields().uuid, player.fields().entity.id())?;
            let guest = host.hub.guests.get(index)?;
            guest.placed.then_some((index, guest))
        });
        let (gi, conn) = match found {
            Some((gi, g)) if g.is_fake() => (gi, g.conn),
            Some(_) => return Err(ActionRefused::NotFake),
            // Not in the hub's list as itself: the acting player, or gone.
            None => {
                return Err(match self.player_is_fake(player) {
                    Some(false) => ActionRefused::NotFake,
                    Some(true) => ActionRefused::Busy,
                    None => ActionRefused::Stale,
                });
            }
        };
        if !self.lan_guest_swaps.is_empty()
            || !self.transactions.is_empty()
            || self.fake_action.acting()
        {
            return Err(ActionRefused::Busy);
        }
        Ok((gi, conn))
    }

    fn fake_action_actor(
        &self,
        player: PlayerRef,
        action: PlayerAction,
    ) -> Result<(usize, u32), ActionRefused> {
        let (gi, conn) = self.idle_fake_actor(player)?;
        if let PlayerAction::InteractOn { location, .. } = action
            && !location.iter().all(|v| v.is_finite())
        {
            return Err(ActionRefused::InvalidSetup);
        }
        if let PlayerAction::Attack { target } | PlayerAction::InteractOn { target, .. } = action
            && (self.native_lifecycle.epoch() != Some(target.epoch())
                || target.id() == player.fields().entity.id())
        {
            return Err(ActionRefused::InvalidTarget);
        }
        Ok((gi, conn))
    }

    fn perform_fake_action(
        &mut self,
        gi: usize,
        conn: u32,
        action: PlayerAction,
    ) -> Result<ActionOutcome, ActionRefused> {
        let acting = Acting::start(&self.fake_action);
        let failed = std::mem::replace(&mut self.use_failed, false);
        let consumed = match action {
            PlayerAction::UseOn { hand, pos, hit } => {
                let hit = super::Hit {
                    pos,
                    face: hit.face,
                    point: hit.point,
                    inside: hit.inside,
                };
                self.guest_use_item_on(conn, gi, hit, hand)
            }
            PlayerAction::UseItem { hand } => self.guest_use_item(conn, gi, hand, None),
            PlayerAction::InteractOn {
                hand,
                target,
                location,
            } => {
                let id = super::entity_id_to_wire(target.id());
                self.guest_interact(conn, gi, id, hand, location)
            }
            PlayerAction::Attack { target } => {
                let id = super::entity_id_to_wire(target.id());
                self.guest_attack(conn, gi, id)
            }
            PlayerAction::BreakBlock { pos } => self.guest_break_block(conn, gi, pos),
        };
        // FAIL ends the click, but is not a consuming InteractionResult.
        let consumed = consumed.map(|used| used && !self.use_failed);
        self.use_failed = failed;
        let consumed = consumed?;
        Ok(match acting.blocked() {
            Some(effect) => ActionOutcome::EffectBlocked(effect),
            None if consumed => ActionOutcome::Consumed,
            None => ActionOutcome::Passed,
        })
    }

    /// Whether `effect` must not start because the player acting is a fake one: true stops it,
    /// and, inside `perform_action`, records it for the action's answer. The one check every
    /// effect a fake can't take part in makes where it starts.
    pub(super) fn fake_blocks(&self, effect: FakeEffect) -> bool {
        if !self.lan_acting_fake {
            return false;
        }
        self.fake_action.block(effect);
        true
    }

    /// Drop the fake players belonging to a level as it closes, and move any virtual operator
    /// parked in that level back to the overworld so its dimension stays valid.
    pub(super) fn remove_level_fake_players(&mut self, dimension: &str) {
        self.with_lan_lifted(|game, host| {
            let mut i = 0;
            while i < host.hub.guests.len() {
                let g = &host.hub.guests[i];
                if g.is_fake() && g.dimension == dimension {
                    let guest = host.hub.guests.remove(i);
                    game.cleanup_fake_player(host, &guest);
                } else if g.is_virtual_operator()
                    && g.dimension == dimension
                    && dimension != "minecraft:overworld"
                {
                    host.hub
                        .guests
                        .update(i, |g| g.dimension = "minecraft:overworld".into());
                    i += 1;
                } else {
                    i += 1;
                }
            }
        });
    }

    /// Whether a live player handle names a connectionless actor.
    pub(super) fn player_is_fake(&self, player: PlayerRef) -> Option<bool> {
        match self.player_handle_read(player)? {
            PlayerRead::Acting { .. } => Some(self.lan_acting_fake),
            PlayerRead::Guest(guest) => Some(guest.is_fake()),
        }
    }
}

/// The temporary state of the same persistent guest, not another player or action engine.
/// Swapped back after the ordinary guest action has restored the server's outer state.
/// `stack` as the API's value; a stack the API can't express (an unknown item, components it
/// has no value for) goes into `kept` instead.
fn api_stack_or_keep(
    stack: Option<horizon_items::items::ItemStack>,
    kept: &mut Vec<horizon_items::items::ItemStack>,
) -> Option<mod_api::ItemStack> {
    let stack = stack?;
    match stack.try_into_api() {
        Ok(api) => Some(api),
        Err(error) => {
            log::warn!(
                "a scoped player action's {} can't be returned ({error:?}): dropped at the actor",
                stack.item
            );
            kept.push(stack);
            None
        }
    }
}

struct ScopedPlayerState {
    motion: Option<Box<PlayerMotion>>,
    position: [f64; 3],
    yaw: f32,
    pitch: f32,
    head_yaw: f32,
    on_ground: bool,
    game_mode: i32,
    previous_game_mode: Option<i32>,
    abilities: PlayerAbilities,
    sneaking: bool,
    sprinting: bool,
    fall_flying: bool,
    inventory: Vec<Option<horizon_items::items::ItemStack>>,
    selected: usize,
    armor: [Option<horizon_items::items::ItemStack>; 4],
    offhand: Option<horizon_items::items::ItemStack>,
    carried: Option<horizon_items::items::ItemStack>,
    equipment: horizon_items::equipment::Equipment,
    effects: horizon_client::effects::PlayerEffects,
    health: f32,
    food: i32,
    saturation: f32,
}
impl ScopedPlayerState {
    fn new(
        resources: &horizon_client::motion::MotionResources,
        items: &horizon_items::items::Items,
        setup: PlayerActionSetup,
    ) -> Result<Self, ActionRefused> {
        // Standing eye height even for secondary use, just as a freshly positioned fake.
        let position = [
            setup.eye[0],
            setup.eye[1] - f64::from(1.62_f32),
            setup.eye[2],
        ];
        let mut motion = PlayerMotion::new(
            resources,
            horizon_core::geometry::Vec3::new(position[0], position[1], position[2]),
        )
        .map_err(|_| ActionRefused::InvalidSetup)?;
        motion.shift_key_down = setup.secondary_use;
        let mut inventory = vec![None; 36];
        inventory[0] = setup
            .stack
            .try_into_engine(items)
            .map_err(ActionRefused::InvalidStack)?;
        Ok(Self {
            motion: Some(Box::new(motion)),
            position,
            yaw: setup.yaw,
            pitch: setup.pitch,
            head_yaw: setup.yaw,
            on_ground: false,
            game_mode: 0,
            previous_game_mode: None,
            abilities: PlayerAbilities::default(),
            sneaking: setup.secondary_use,
            sprinting: false,
            fall_flying: false,
            inventory,
            selected: 0,
            armor: Default::default(),
            offhand: None,
            carried: None,
            equipment: Default::default(),
            effects: Default::default(),
            health: 20.0,
            food: 20,
            saturation: 5.0,
        })
    }

    fn swap(&mut self, guest: &mut Guest) {
        std::mem::swap(&mut self.motion, &mut guest.motion);
        std::mem::swap(&mut self.position, &mut guest.position);
        std::mem::swap(&mut self.yaw, &mut guest.yaw);
        std::mem::swap(&mut self.pitch, &mut guest.pitch);
        std::mem::swap(&mut self.head_yaw, &mut guest.head_yaw);
        std::mem::swap(&mut self.on_ground, &mut guest.on_ground);
        std::mem::swap(&mut self.game_mode, &mut guest.game_mode);
        std::mem::swap(&mut self.previous_game_mode, &mut guest.previous_game_mode);
        std::mem::swap(&mut self.abilities, &mut guest.abilities);
        std::mem::swap(&mut self.sneaking, &mut guest.sneaking);
        std::mem::swap(&mut self.sprinting, &mut guest.sprinting);
        std::mem::swap(&mut self.fall_flying, &mut guest.fall_flying);
        std::mem::swap(&mut self.inventory, &mut guest.inventory);
        std::mem::swap(&mut self.selected, &mut guest.selected);
        std::mem::swap(&mut self.armor, &mut guest.armor);
        std::mem::swap(&mut self.offhand, &mut guest.offhand);
        std::mem::swap(&mut self.carried, &mut guest.carried);
        std::mem::swap(&mut self.equipment, &mut guest.equipment);
        std::mem::swap(&mut self.effects, &mut guest.effects);
        std::mem::swap(&mut self.health, &mut guest.health);
        std::mem::swap(&mut self.food, &mut guest.food);
        std::mem::swap(&mut self.saturation, &mut guest.saturation);
    }
}

/// A fake player's `perform_action` in progress: set for its length by [`Acting`], whose drop
/// clears it on every exit, an early return or a panic unwinding through a mod's hook, and the
/// effect it stopped, cleared as each action starts.
#[derive(Default)]
pub(super) struct FakeAction {
    acting: AtomicBool,
    suppress_swing: AtomicBool,
    /// The first effect stopped since the action started.
    blocked: Mutex<Option<FakeEffect>>,
}
impl FakeAction {
    /// Whether a fake player's action or mod-initiated attack is running.
    pub(super) fn acting(&self) -> bool {
        self.acting.load(Ordering::Relaxed)
    }
    /// Whether arm swings are suppressed for the current mod-initiated attack.
    pub(super) fn suppress_swing(&self) -> bool {
        self.suppress_swing.load(Ordering::Relaxed)
    }
    fn block(&self, effect: FakeEffect) {
        // The first effect stopped is the one the action answers.
        self.blocked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert(effect);
    }
}
/// Marks a fake player's action or mod-initiated attack as running until it drops.
pub(super) struct Acting(Arc<FakeAction>);
impl Acting {
    pub(super) fn start(action: &Arc<FakeAction>) -> Self {
        *action
            .blocked
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        action.suppress_swing.store(false, Ordering::Relaxed);
        action.acting.store(true, Ordering::Relaxed);
        Self(Arc::clone(action))
    }
    /// Marks a mod-initiated attack as running while suppressing `swing_arm` until dropped.
    pub(super) fn start_unswung(action: &Arc<FakeAction>) -> Self {
        *action
            .blocked
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        action.suppress_swing.store(true, Ordering::Relaxed);
        action.acting.store(true, Ordering::Relaxed);
        Self(Arc::clone(action))
    }
    /// The effect this action stopped, if any.
    fn blocked(&self) -> Option<FakeEffect> {
        *self
            .0
            .blocked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}
impl Drop for Acting {
    fn drop(&mut self) {
        self.0.suppress_swing.store(false, Ordering::Relaxed);
        self.0.acting.store(false, Ordering::Relaxed);
    }
}
