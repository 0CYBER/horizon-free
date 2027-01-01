impl Game<'_> {
    /// `handleInteract`'s entity use for a guest or the persistent fake: the border and
    /// interaction range, then that entity and hand only, never an air-use fallback.
    pub(in crate::game) fn guest_interact(
        &mut self,
        conn: u32,
        gi: usize,
        id: i32,
        hand: Hand,
        location: [f64; 3],
    ) -> Result<bool, ActionRefused> {
        // An armor stand or an item frame swaps a stack with the hand: the ledger sees both
        // sides, so the stack's move off the entity is proven.
        let observation = self.provenance_holder_before(conn, id);
        let used = self.guest_interact_unobserved(conn, gi, id, hand, location);
        if let Some(observation) = observation {
            self.provenance_player_after(observation, Cause::Place, None);
        }
        used
    }

    fn guest_interact_unobserved(
        &mut self,
        conn: u32,
        gi: usize,
        id: i32,
        hand: Hand,
        location: [f64; 3],
    ) -> Result<bool, ActionRefused> {
        if self.refuse_quarantined_hand(gi, hand) {
            return Ok(false);
        }

        if let Some(target) = self.guest_target_box(gi, id) {
            if !self.inside_border(&target) {
                return Err(ActionRefused::Protected);
            }
            if self.as_guest_at(gi, conn, |g| {
                g.within_entity_interaction_range(&target, 3.0)
            }) != Ok(true)
            {
                return Err(ActionRefused::OutOfReach);
            }
        } else {
            return Err(ActionRefused::InvalidTarget);
        }
        // LeashFenceKnotEntity.interact.
        if let Some(knot) = self.knot_at_id(id) {
            let summoned = self.summoned_knots().any(|(knot, _)| knot as i32 == id);
            let used = self
                .as_guest_at(gi, conn, |g| {
                    let swings = g.swings_started;
                    let consumed = g.with_use_animations(|g| {
                        // `Player.interactOn` passes for a spectator.
                        g.with_hand(hand, |g| {
                            if g.spectator() {
                                false
                            } else if summoned {
                                let target = InteractTarget { id, location };
                                g.interact_entity(Some(target)).unwrap_or(false)
                            } else {
                                !g.held_on_cooldown() && g.use_knot(knot, true)
                            }
                        })
                    });
                    reset_use_attack_strength(&mut g.attack_ticks, swings, g.swings_started);
                    (g.swings_started != swings, consumed)
                })
                .ok();
            self.lan_swing_back(conn, used.map(|u| u.0));
            return Ok(used.is_some_and(|u| u.1));
        }
        let host = self.lan.as_ref().ok_or(ActionRefused::Stale)?;
        let before = host.hub.guests[gi].vehicle;
        // Packet interactions aim the server's ray at the clicked entity. A fake already
        // supplies its own viewpoint; its explicit target must not change that rotation.
        if !host.hub.guests[gi].is_fake() && self.look_at_entity(gi, id, Some(location)).is_none() {
            return Ok(false);
        }
        let target = InteractTarget { id, location };
        let used = self
            .as_guest_at(gi, conn, |g| {
                let saved = g.guest_use;
                let failed = std::mem::replace(&mut g.use_failed, false);
                g.guest_use = Some(GuestUse::Entity(hand, target));
                let swings = g.swings_started;
                let consumed = matches!(g.use_item(), Ok(Some(_))) && !g.use_failed;
                g.guest_use = saved;
                g.use_failed = failed;
                reset_use_attack_strength(&mut g.attack_ticks, swings, g.swings_started);
                (g.swings_started != swings, consumed)
            })
            .ok();
        self.lan_swing_back(conn, used.map(|u| u.0));
        self.guest_boarded(conn, before);
        Ok(used.is_some_and(|u| u.1))
    }

    /// `ServerGamePacketListenerImpl.handleAttack` for guest `conn` (at `gi`) hitting
    /// entity `id`: the border and the attack range, the native mods' `attack_entity`, then
    /// `Player.attack` for a player, a mob or another entity, and the deflection of a fireball,
    /// a wind charge or a shulker bullet. True when the blow landed. A fake player's
    /// `PlayerRef::perform_action` runs it as the packet does.
    pub(in crate::game) fn guest_attack(
        &mut self,
        conn: u32,
        gi: usize,
        id: i32,
    ) -> Result<bool, ActionRefused> {
        if self.refuse_quarantined_hand(gi, Hand::Main) {
            self.record_refused_attack(gi, id);
            return Ok(false);
        }

        let Some(host) = self.lan.as_ref() else {
            return Err(ActionRefused::Stale);
        };
        let attacker = &host.hub.guests[gi];
        if attacker.spectator() {
            self.record_refused_attack(gi, id);
            return Ok(false);
        }
        // Reject hidden targets and vanished attackers before range checks or hooks.
        if host.hub.guests.iter().any(|g| {
            g.entity_id == id
                && g.conn != conn
                && host.hub.here(g)
                && !host.hub.guests_can_melee(attacker, g)
        }) {
            self.record_refused_attack(gi, id);
            return Ok(false);
        }
        // handleAttack: a target inside the world border, then
        // `isWithinAttackRange(mainHandItem, box, 3.0)` before anything else, players,
        // mobs, objects and fireballs alike.
        if let Some(target) = self.guest_target_box(gi, id) {
            if !self.inside_border(&target) {
                self.record_refused_attack(gi, id);
                return Err(ActionRefused::Protected);
            }
            if self.as_guest_at(gi, conn, |g| g.within_attack_range(&target)) != Ok(true) {
                self.record_refused_attack(gi, id);
                return Err(ActionRefused::OutOfReach);
            }
        }
        // `handleAttack`, next: a main hand with a `PIERCING_WEAPON` ends
        // the attack here, before the invalid-target disconnect in
        // `guest_attack_stops` — a spear only jabs, through the Stab
        // player action (`guest_jab`), so a raw Attack packet naming a
        // mob, a player or a fireball lands nothing.
        let held = self.as_guest_at(gi, conn, |g| {
            // With the 5 ticks a client may be ahead.
            let too_early = g.cannot_attack_with_item(g.attack_ticks, 5);
            (g.holds_piercing_weapon(), too_early)
        });
        let (pierces, too_early) = held.unwrap_or_default();
        if pierces {
            self.record_refused_attack(gi, id);
            return Ok(false);
        }
        if self.guest_attack_stops(gi, id) {
            self.record_refused_attack(gi, id);
            return Ok(false);
        }
        // `handleAttack`, last: an item that has to charge first.
        if too_early {
            self.record_refused_attack(gi, id);
            return Ok(false);
        }
        self.guest_player_attack(conn, gi, id, true)
            .map_err(|refused| match refused {
                mod_api::AttackRefused::Stale | mod_api::AttackRefused::OtherLevel => {
                    ActionRefused::Stale
                }
                mod_api::AttackRefused::Busy => ActionRefused::Busy,
                _ => ActionRefused::InvalidTarget,
            })
    }

    /// `Player.attack(target)` for guest `conn` (at `gi`) hitting entity `id`.
    /// Both the packet path (`guest_attack`, with `packet_reach = true`) and `PlayerRef::attack`
    /// (`packet_reach = false`, under an unswung `Acting` guard) run through here.
    pub(in crate::game) fn guest_player_attack(
        &mut self,
        conn: u32,
        gi: usize,
        id: i32,
        packet_reach: bool,
    ) -> Result<bool, mod_api::AttackRefused> {
        use mod_api::AttackRefused;
        // Native mods, where Player.attack starts: the global `attack_entity`,
        // then the held item's `on_left_click_entity` Part. A canceled blow
        // does nothing (game/native_hooks.rs).
        let Some(host) = self.lan.as_ref() else {
            return Err(AttackRefused::Stale);
        };
        let attacker = &host.hub.guests[gi];
        let target_entity = if let Some(g) = host
            .hub
            .guests
            .iter()
            .find(|g| g.entity_id == id && g.conn != conn && host.hub.here(g))
        {
            if !host.hub.guests_can_melee(attacker, g) {
                if packet_reach {
                    self.record_refused_attack(gi, id);
                }
                return Ok(false);
            }
            Some((None, "minecraft:player".to_owned(), g.position))
        } else {
            // The mod hooks hear no natural fence knot (#13036).
            self.level_entity(id)
                .filter(|t| !matches!(t, crate::game::commands::Target::Knot(_)))
                .map(|t| {
                    (
                        Some(t),
                        self.target_type(t),
                        self.target_position(t).unwrap_or_default(),
                    )
                })
        };
        if let Some((target_opt, kind, at)) = target_entity {
            if self.as_guest_at(gi, conn, |g| {
                let mut canceled = false;
                let dimension = g.dim.id();
                g.native_attack_entity(dimension, id, &kind, at, &mut canceled);
                canceled || g.native_left_click_entity_event(id, &kind)
            }) == Ok(true)
            {
                if packet_reach {
                    self.record_refused_attack(gi, id);
                }
                return Ok(false);
            }
            // `Player.cannotAttack`: `!target.isAttackable()` stops the attack cleanly.
            if let Some(target) = target_opt
                && !self.entity_is_attackable(target)
            {
                if packet_reach {
                    self.record_refused_attack(gi, id);
                }
                return Ok(false);
            }
            // ServerGamePacketListenerImpl.handleAttack names the entity.
            // Revalidate after hooks, never pick a different target by ray.
            use crate::game::commands::Target;
            if let Some(named @ (Target::Tnt(_) | Target::General(_))) = target_opt {
                if self.level_entity(id) == Some(named) {
                    if packet_reach {
                        self.record_guest_attack(conn, gi, id, false);
                    }
                    let _ = self.as_guest_at(gi, conn, |g| {
                        if let Target::Tnt(tnt) = named {
                            g.attack_primed_tnt(tnt);
                        } else {
                            let ((_, scale, _, _), admitted) = g.melee_damage_with_admission(
                                &kind,
                                false,
                                Some(crate::game::wire_entity_id_to_u32(id)),
                            );
                            g.attack_nonliving_without_damage(&kind, scale, admitted);
                        }
                    });
                    return Ok(!packet_reach);
                }
                if packet_reach {
                    self.record_refused_attack(gi, id);
                }
                return Ok(false);
            }
        }
        // Every refusal is behind: only now does the recorder learn who and where the
        // target of a guest's own packet is.
        if packet_reach {
            self.record_guest_attack(conn, gi, id, false);
        }
        // `Interaction.skipAttackInteraction` keeps the blow on itself, and
        // `Player.attack` for it is not ported: re-picking the crosshair here
        // must not find a mob behind the interaction's box (#19010).
        if let Ok(id) = u32::try_from(id)
            && self
                .others
                .iter()
                .any(|o| o.id == id && o.interaction.is_some())
        {
            return Ok(false);
        }
        if let Some(victim) = self.pvp_victim(conn, id) {
            if let Ok(Some(strike)) = self.as_guest_at(gi, conn, |g| g.pvp_strike(id as u32))
                && let Some(dealt) = self.pvp_land(victim, &strike)
            {
                let target = self.pvp_smash_target(victim);
                let sent = self
                    .as_guest_at(gi, conn, |g| g.pvp_hit_after(&dealt, target, &strike))
                    .ok()
                    .flatten();
                self.send_guest_motion(conn, sent);
                return Ok(true);
            }
            return Ok(!packet_reach);
        }
        // A ghast's fireball or a wind charge: turned along the guest's own
        // view (ServerGamePacketListenerImpl.handleInteract, then
        // Player.attack's AIM_DEFLECT).
        if let Some(i) = self
            .creatures
            .projectiles
            .iter()
            .position(|p| p.id != 0 && p.id as i32 == id && self.attackable_projectile(p))
        {
            return Ok(self.as_guest_at(gi, conn, |g| {
                if packet_reach && !g.within_interaction_range(i) {
                    return false;
                }
                if matches!(
                    g.creatures.projectiles[i].kind,
                    horizon_client::projectiles::ProjectileKind::ShulkerBullet { .. }
                ) {
                    g.hit_shulker_bullet(i);
                } else {
                    g.deflect(i);
                }
                true
            }) == Ok(true));
        }
        fn strike_as_guest<'a>(
            game: &mut Game<'a>,
            conn: u32,
            gi: usize,
            id: i32,
            strike: impl FnOnce(&mut Game<'a>),
        ) {
            // A mace's smash sets the attacker's velocity and sends it at once, before the
            // Wind Burst's push (MaceItem.hurtEnemy, then the post-attack effects).
            let sent = game
                .as_guest_at(gi, conn, |g| {
                    let marked = g
                        .player
                        .as_mut()
                        .is_some_and(|p| std::mem::take(&mut p.health.sync_velocity));
                    strike(g);
                    let p = g.player.as_mut()?;
                    let sent = std::mem::replace(&mut p.health.sync_velocity, marked);
                    sent.then_some(p.velocity)
                })
                .ok()
                .flatten();
            game.send_guest_motion(conn, sent);
            // The mob now answers to this guest (game/network/lan_mobs.rs).
            if let Ok(id) = u32::try_from(id)
                && let Some(host) = game.lan.as_ref()
                && host.hub.guests[gi].participates_in_player_simulation()
            {
                game.bind_mob_attacker(id, Some(conn));
            }
        }

        if let Some(index) = self
            .mobs
            .iter()
            .position(|m| m.id as i32 == id && !m.removed && m.alive())
            .filter(|_| self.dragon.get(id as u32).is_none())
        {
            let Some(host) = self.lan.as_ref() else {
                return Err(AttackRefused::Stale);
            };
            if host.hub.guests[gi].vehicle == Some(self.mobs[index].id) {
                return Ok(false);
            }
            strike_as_guest(self, conn, gi, id, |g| {
                g.attack_mob(index);
                g.swing_arm();
            });
            return Ok(true);
        }
        let Some(host) = self.lan.as_ref() else {
            return Err(AttackRefused::Stale);
        };
        let (old_yaw, old_pitch) = (host.hub.guests[gi].yaw, host.hub.guests[gi].pitch);
        let boat = self.boats.iter().position(|boat| boat.id as i32 == id);
        if !packet_reach && boat.is_none() {
            return self
                .as_guest_at(gi, conn, |g| g.strike_named_special(id as u32))
                .map_err(|_| AttackRefused::Stale)?;
        }
        // A packet names its target already. Keep the attacker's actual yaw
        // for the boat's knockback instead of aiming a ray at its center.
        if boat.is_none() && self.look_at_entity(gi, id, None).is_none() {
            return Err(AttackRefused::Unsupported);
        }
        strike_as_guest(self, conn, gi, id, |g| {
            if let Some(index) = boat {
                g.strike_boat(index);
                g.swing_arm();
            } else {
                g.attack();
            }
        });
        let Some(host) = self.lan.as_mut() else {
            return Err(AttackRefused::Stale);
        };
        {
            let value = old_yaw;
            host.hub.guests.update(gi, |guest| guest.yaw = value);
        }
        {
            let value = old_pitch;
            host.hub.guests.update(gi, |guest| guest.pitch = value);
        }
        Ok(true)
    }
}
