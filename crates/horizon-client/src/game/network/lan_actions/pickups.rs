use super::*;

impl Game<'_> {
    /// Dropped items touching a guest go into their inventory
    /// (`ItemEntity.playerTouch`, then `ServerPlayer.onItemPickup`).
    pub(in crate::game) fn guest_pickups(&mut self, gi: usize) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let (conn, mode, position, dims, id, uuid) = {
            let g = &host.hub.guests[gi];
            (
                g.conn,
                g.game_mode,
                g.position,
                g.dimensions(),
                g.entity_id,
                horizon_client::lan::playerdata::uuid_ints(g.uuid),
            )
        };
        if mode == SPECTATOR || self.dropped.is_empty() {
            return;
        }
        // The test below takes items whose box meets the guest's box grown by
        // (1.0, 0.5, 1.0), which reaches 0.3 + 1.0 past their centre on x and
        // z: their positions stay within these columns.
        if let Some(columns) = self.pickup_columns.as_mut()
            && !columns.may_reach_area(
                &self.dropped,
                (
                    (position[0] - 1.5).floor() as i32,
                    (position[0] + 1.5).floor() as i32,
                ),
                (
                    (position[2] - 1.5).floor() as i32,
                    (position[2] + 1.5).floor() as i32,
                ),
            )
        {
            return;
        }
        // `Player.aiStep`'s pickup area: the player's box grown by (1.0, 0.5, 1.0), which an
        // item's box touches when it overlaps it (`AABB.intersects`, strict).
        let w = f64::from(dims.width) / 2.0;
        let reach = Aabb::new(
            Vec3::new(position[0] - w, position[1], position[2] - w),
            Vec3::new(
                position[0] + w,
                position[1] + f64::from(dims.height),
                position[2] + w,
            ),
        )
        .inflate(Vec3::new(1.0, 0.5, 1.0));
        let listens = mod_api::__private::listened(mod_api::HookId::ItemPickedUp);
        let near: Vec<_> = self
            .dropped
            .iter()
            .filter(|d| {
                (listens || (d.pickup_delay == 0 && d.target.is_none_or(|t| t == uuid)))
                    && d.bounds().intersects(reach)
            })
            .map(|d| d.id)
            .collect();
        let mut taken = Vec::new();
        for item_id in near.into_iter().rev() {
            let Some(mut i) = self.dropped.iter().position(|d| d.id == item_id) else {
                continue;
            };
            let answer = if listens {
                let answer = self
                    .as_guest(conn, |g| g.native_pickup_answer(item_id))
                    .unwrap_or_default();
                // Only a dispatched callback can invalidate the original index.
                let Some(at) = self.dropped.iter().position(|d| d.id == item_id) else {
                    continue;
                };
                i = at;
                answer
            } else {
                mod_api::TriState::Default
            };
            let d = &mut self.dropped[i];
            if !Self::pickup_decision(&mut d.pickup_delay, d.target, uuid, answer) {
                continue;
            }
            let observation = self.provenance_player_before(conn, Some(item_id));
            let stack = self.dropped[i].stack.clone();
            let before = stack.count;
            let kind = stack.item.clone();
            let thrower = self.dropped[i].thrower;
            let Some(rest) = self.as_guest(conn, |g| g.native_pickup_insert(&stack)) else {
                continue;
            };
            // Where the entity is and what it holds once the pickup is told: `None` when a mod
            // removed it.
            let after = match rest {
                Some(rest) if rest.count >= before => continue,
                // `item_picked_up_partial`: the remainder is the entity's while mods hear it, and
                // the count after comes from the entity.
                Some(rest)
                    if mod_api::__private::listened(mod_api::HookId::ItemPickedUpPartial) =>
                {
                    self.dropped[i].stack = rest.clone();
                    let told = self.as_guest(conn, |g| g.native_pickup_partial(&stack, rest));
                    let at = self.dropped.iter().position(|d| d.id == item_id);
                    if let (Some(at), Some(remaining)) = (at, told) {
                        match remaining {
                            Some(remaining) => self.dropped[at].stack = remaining,
                            None => self.dropped[at].stack.count = 0,
                        }
                    }
                    at
                }
                Some(rest) => {
                    self.dropped[i].stack = rest;
                    Some(i)
                }
                // ItemEntityPickupEvent.Post, only on a whole pickup: the empty remainder is the
                // entity's while mods hear it, and the count after comes from the entity.
                None if mod_api::__private::listened(mod_api::HookId::ItemPickedUpPost) => {
                    self.dropped[i].stack.count = 0;
                    let raised = self
                        .as_guest(conn, |g| g.native_pickup_post(item_id, &stack))
                        .flatten();
                    let at = self.dropped.iter().position(|d| d.id == item_id);
                    if let (Some(at), Some(raised)) = (at, raised) {
                        self.dropped[at].stack = raised;
                    }
                    at
                }
                None => {
                    self.dropped[i].stack.count = 0;
                    Some(i)
                }
            };
            let left = after.map_or(0, |at| self.dropped[at].stack.count);
            let count = before.saturating_sub(left);
            if count == 0 {
                continue;
            }
            let picked = match after {
                Some(at) if left > 0 => self.dropped[at].stack.clone(),
                // ItemEntity.playerTouch: an emptied stack is discarded with the count taken.
                Some(at) => {
                    let mut picked = self.remove_dropped(at).stack;
                    picked.count = count;
                    picked
                }
                None => {
                    let mut picked = stack;
                    picked.count = count;
                    picked
                }
            };
            self.as_guest(conn, |g| {
                // `ItemEntity.playerTouch` awards and tells `orgCount`, the stack
                // before `Inventory.add`, not the amount that fit.
                g.award_stat("picked_up", &kind, before as i32);
                if let Some(thrower) = thrower {
                    g.trigger_thrown_picked_up_by_player(&picked, thrower);
                }
            });
            if let Some(observation) = observation {
                self.provenance_player_after(
                    observation,
                    horizon_core::provenance::Cause::Pickup,
                    None,
                );
            }
            if after.is_some() {
                taken.push((item_id, before));
            }
        }
        // Entity.take: the clients play the pickup sound themselves
        // (handleTakeItemEntity).
        if let Some(host) = self.lan.as_ref() {
            for (item, count) in taken {
                host.hub.take_item(item as i32, id, count as i32, position);
            }
        }
    }

    /// `Player.aiStep` touching arrows in the guest's box grown by (1, 0.5, 1):
    /// `AbstractArrow.playerTouch` for a guest, as `touch_arrows` does for the
    /// host's player. The guest's own client plays the pickup sound
    /// (`handleTakeItemEntity`).
    pub(super) fn guest_arrows(&mut self, gi: usize) {
        use horizon_client::arrows::Touch;
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let (conn, id, at, creative, unable, dims, player, name) = {
            let g = &host.hub.guests[gi];
            (
                g.conn,
                g.entity_id,
                g.position,
                g.creative(),
                g.spectator() || g.dead || g.health <= 0.0,
                g.dimensions(),
                g.uuid,
                g.name.clone(),
            )
        };
        if unable || self.creatures.projectiles.is_empty() {
            return;
        }
        let w = f64::from(dims.width) / 2.0;
        let reach = Aabb::new(
            Vec3::new(at[0] - w, at[1], at[2] - w),
            Vec3::new(at[0] + w, at[1] + f64::from(dims.height), at[2] + w),
        )
        .inflate(Vec3::new(1.0, 0.5, 1.0));
        // Most players stand where no arrow lies: the columns the arrows' boxes reach answer that without
        // lifting and walking every projectile for each player.
        if !self
            .arrow_columns
            .may_reach(&self.creatures.projectiles, reach)
        {
            return;
        }
        let mut projectiles = self.creatures.projectiles.lift();
        #[cfg(test)]
        crate::game::entity::taken_pass_tests::after_take(self);
        let mut picked = Vec::new();
        projectiles.retain(|shot| {
            let Some(a) = shot.arrow.as_ref().filter(|a| !a.removed) else {
                return true;
            };
            let p = shot.position;
            let bounds = Aabb::new(
                Vec3::new(p.x - 0.25, p.y, p.z - 0.25),
                Vec3::new(p.x + 0.25, p.y + 0.5, p.z + 0.25),
            );
            if !bounds.intersects(reach) {
                return true;
            }
            let taken = match a.player_touch(creative) {
                Touch::Ignore => false,
                Touch::Take => true,
                // Inventory.add: a creative player takes what does not fit.
                Touch::Give(stack) => {
                    self.as_guest(conn, |g| g.add_stack_to_inventory(stack))
                        .flatten()
                        .is_none()
                        || creative
                }
            };
            if taken {
                picked.push(shot.clone());
            }
            !taken
        });
        self.creatures.projectiles.restore(
            projectiles,
            horizon_client::join_seq::RestoreOrder::SurvivorsFirst,
        );
        for shot in picked {
            if let Some(arrow) = shot.arrow.as_ref() {
                self.native_player_pickup_arrow(player, &name, shot.id, &arrow.pickup_item.item);
            }
            if let Some(host) = self.lan.as_ref() {
                host.hub.take_item(shot.id as i32, id, 1, at);
            }
        }
    }

    /// `Player.tick`'s takeXpDelay and `Player.aiStep`'s touch of the
    /// experience orbs in the guest's box grown by 1, 0.5, 1: one of them at
    /// random, at most every 2 ticks (`ExperienceOrb.playerTouch`), repairs
    /// with Mending and gives the rest as points. Everyone near hears it.
    pub(super) fn guest_orbs(&mut self, gi: usize) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let g = &host.hub.guests[gi];
        let own = g.bounds();
        let vehicle = g.vehicle;
        let (conn, id, at, player, name) =
            (g.conn, g.entity_id, g.position, g.uuid, g.name.clone());
        let unable = g.spectator() || g.dead || g.health <= 0.0;
        let play = host.play.entry(conn).or_default();
        let cooldown = if play.xp_delay > 0 {
            play.xp_delay -= 1;
            Some(play.xp_delay)
        } else {
            None
        };
        let delayed = play.xp_delay > 0;
        if let Some(cooldown) = cooldown {
            self.native_player_exp_cooldown_change(player, &name, cooldown);
        }
        if unable {
            return;
        }
        let area = match vehicle.and_then(|v| self.guest_target_box(gi, v as i32)) {
            Some(vehicle) => own.union_bounds(vehicle).inflate(Vec3::new(1.0, 0.0, 1.0)),
            None => own.inflate(Vec3::new(1.0, 0.5, 1.0)),
        };
        let touching = crate::game::item_entities::touching_orbs(&self.orbs, area);
        if touching.is_empty() {
            return;
        }
        // Player.aiStep draws before ExperienceOrb.playerTouch checks the cooldown.
        let pick =
            |player: &mut PlayerMotion| player.random.next_int_bound(touching.len() as i32).ok();
        let pick = self
            .lan
            .as_mut()
            .and_then(|host| {
                host.hub
                    .update_guest(conn, |g| g.motion.as_deref_mut().and_then(pick))
                    .flatten()
            })
            .or_else(|| {
                // A guest whose body has yet to be initialized gets it on their first turn.
                self.as_guest(conn, |game| game.player.as_mut().and_then(pick))
                    .flatten()
            });
        let Some(pick) = pick.filter(|_| !delayed) else {
            return;
        };
        // A merged orb gives its value once per count and goes at zero.
        let index = touching[pick as usize];
        let mut orb = self.orbs[index].clone();
        let mut canceled = false;
        // Swapping the guest in costs: only when a mod hears the pickup.
        let listened = (self.serving.is_some() || self.options.dedicated.is_some())
            && mod_api::__private::listened(mod_api::HookId::PickupXp);
        if listened {
            let dimension = self.dim.id();
            let called = self.as_guest(conn, |game| {
                let player = game.native_acting_id();
                game.native_pickup_xp(
                    player,
                    dimension,
                    orb.id,
                    &mut orb.value,
                    &mut orb.count,
                    &mut canceled,
                );
            });
            if called.is_none() || canceled {
                return;
            }

            orb.count = orb.count.max(1);
            self.orbs[index].value = orb.value;
            self.orbs[index].count = orb.count;
        }
        if orb.count <= 1 {
            self.remove_orb(index);
        } else {
            self.orbs[index].count -= 1;
        }
        if let Some(host) = self.lan.as_mut() {
            host.play.entry(conn).or_default().xp_delay = 2;
        }
        self.native_player_exp_cooldown_change(player, &name, 2);
        if let Some(host) = self.lan.as_ref() {
            host.hub.take_item(orb.id as i32, id, 1, at);
        }
        // ClientPacketListener.handleTakeItemEntity's sound, at the orb.
        let mut random = horizon_client::random_source::create(); // the listener's own stream
        let pitch = (random.next_float() - random.next_float()) * 0.35 + 0.9;
        let p = orb.position;
        self.audio.play(
            "minecraft:entity.experience_orb.pickup",
            Some([p.x, p.y, p.z]),
            0.1,
            pitch,
        );
        let value = orb.value.max(0) as u32;
        self.as_guest(conn, |game| {
            let rest = game.mending(value);
            if rest > 0 {
                game.give_experience_points(rest.min(i32::MAX as u32) as i32);
            }
        });
    }
}

#[cfg(test)]
#[path = "tests/pickup_post_tests.rs"]
mod pickup_post_tests;

#[cfg(test)]
#[path = "tests/pickup_reach_tests.rs"]
mod pickup_reach_tests;

#[cfg(test)]
#[path = "tests/orb_merge_contract_tests.rs"]
mod orb_merge_contract_tests;

#[cfg(test)]
#[path = "tests/arrow_column_tests.rs"]
mod arrow_column_tests;

/// The block columns (x, z) the box of any arrow on the projectile list reaches, kept with the list's
/// [`ListStamp`](horizon_client::join_seq::ListStamp) and built again after any write to it. A box that meets an
/// area shares a column with it (a point of their overlap lies in both), so "no column" is "no arrow there".
#[derive(Default)]
pub(in crate::game) struct ArrowColumns {
    stamp: Option<horizon_client::join_seq::ListStamp>,
    cells: horizon_client::fast_hash::FxHashSet<(i32, i32)>,
}
impl ArrowColumns {
    /// Whether an arrow's box (`guest_arrows`: 0.5 wide, 0.5 high at its position) may meet `area`.
    pub(in crate::game) fn may_reach(
        &mut self,
        shots: &horizon_client::join_seq::JoinList<horizon_client::projectiles::Projectile, false>,
        area: Aabb,
    ) -> bool {
        if self.stamp != Some(shots.stamp()) {
            self.stamp = Some(shots.stamp());
            self.fill(
                shots
                    .iter()
                    .filter(|s| s.arrow.is_some())
                    .map(|s| s.position),
            );
        }
        self.reaches(area)
    }

    /// The columns of the arrows at `positions`.
    fn fill(&mut self, positions: impl Iterator<Item = Vec3>) {
        self.cells.clear();
        for p in positions {
            for cx in (p.x - 0.25).floor() as i32..=(p.x + 0.25).floor() as i32 {
                for cz in (p.z - 0.25).floor() as i32..=(p.z + 0.25).floor() as i32 {
                    self.cells.insert((cx, cz));
                }
            }
        }
    }

    /// Whether any kept column lies under `area`.
    fn reaches(&self, area: Aabb) -> bool {
        if self.cells.is_empty() {
            return false;
        }
        let (lo, hi) = (area.min_position(), area.max_position());
        let (x0, x1) = (lo.x.floor() as i32, hi.x.floor() as i32);
        let (z0, z1) = (lo.z.floor() as i32, hi.z.floor() as i32);
        // A box that is not a number reaches nowhere a column can say: let the walk answer.
        if !(lo.x.is_finite() && lo.z.is_finite() && hi.x.is_finite() && hi.z.is_finite())
            || x1 - x0 > 64
            || z1 - z0 > 64
        {
            return true;
        }
        (x0..=x1).any(|x| (z0..=z1).any(|z| self.cells.contains(&(x, z))))
    }
}
