//! What a projectile can strike: the mobs, the player, the dragon's parts and
//! End crystals, and the entities that are pickable (boats, minecarts, primed
//! TNT, item frames, armor stands), with the hits on frames and stands.
use super::super::Game;
use super::super::commands::Target;
use horizon_client::arrows::EntityHit;
use horizon_client::mobs::Who;
use horizon_client::projectiles::{Projectile, ProjectileKind};
use horizon_core::geometry::{Aabb, Vec3};

impl Game<'_> {
    /// The boats, minecarts, primed TNT, item frames and armor stands a
    /// projectile can strike (`VehicleEntity.isPickable`, `PrimedTnt.isPickable`,
    /// `BlockAttachedEntity.isPickable`, `ArmorStand.isPickable`: not a marker).
    /// A stand without gravity has `noPhysics` (`ArmorStand.hasPhysics`), which
    /// only hurting projectiles skip (`drop_no_physics_stands`).
    pub(in crate::game) fn pickable_object_targets(&self) -> Vec<(Who, Aabb)> {
        let mut targets: Vec<(Who, Aabb)> = self
            .boats
            .iter()
            .map(|b| (Who::Mob(b.id), b.bounds()))
            .collect();
        targets.extend(self.carts.iter().map(|c| (Who::Mob(c.id), c.bounds())));
        targets.extend(self.tnts.iter().map(|t| (Who::Mob(t.id), t.bounds())));
        targets.extend(self.item_frames.iter().map(|f| {
            let (lo, hi) = f.bounds();
            (
                Who::Mob(f.id),
                Aabb::new(
                    Vec3::new(lo[0], lo[1], lo[2]),
                    Vec3::new(hi[0], hi[1], hi[2]),
                ),
            )
        }));
        targets.extend(
            self.armor_stands
                .iter()
                .filter(|a| !a.marker)
                .map(|a| (Who::Mob(a.id), a.bounds())),
        );
        targets
    }
    /// `AbstractHurtingProjectile.canHitEntity`: `!entity.noPhysics`; a
    /// shulker bullet has the same override (`ShulkerBullet.canHitEntity`:
    /// `super.canHitEntity(entity) && !entity.noPhysics`). A fireball, a
    /// wither skull, a dragon fireball, a wind charge and a shulker bullet
    /// fly through an armor stand whose effective `noPhysics` holds
    /// (`no_physics.unwrap_or(marker || no_gravity)`, as `ArmorStand`
    /// recomputes it); an arrow, a trident or a thrown item still hits it.
    /// Takes those stands out of `targets` for such a kind.
    pub(in crate::game) fn drop_no_physics_stands(
        &self,
        kind: &ProjectileKind,
        targets: &mut Vec<(Who, Aabb)>,
    ) {
        if !matches!(
            kind,
            ProjectileKind::SmallFireball
                | ProjectileKind::LargeFireball { .. }
                | ProjectileKind::DragonFireball
                | ProjectileKind::WitherSkull { .. }
                | ProjectileKind::WindCharge
                | ProjectileKind::BreezeWindCharge
                | ProjectileKind::ShulkerBullet { .. }
        ) {
            return;
        }
        targets.retain(|(who, _)| {
            !matches!(who, Who::Mob(id)
            if self.armor_stands.iter().any(|a| {
                a.id == *id && a.no_physics.unwrap_or(a.marker || a.no_gravity)
            }))
        });
    }
    /// A projectile's hit on armor stand `id`: `ArmorStand.hurtServer` for the
    /// projectile's damage type (`AbstractArrow`, `ThrownTrident`, `SmallFireball`,
    /// `LargeFireball`, `WitherSkull` and `WindCharge` `onHitEntity`). An arrow or
    /// a trident is then done: spent, or turned back when the stand refused it
    /// (true). Any other projectile goes on to its own hit (false): a burst, a
    /// break, an explosion. Not a stand: false, and nothing happens.
    pub(in crate::game) fn projectile_hits_stand(&mut self, p: &Projectile, id: u32) -> bool {
        if !self.armor_stands.iter().any(|a| a.id == id) {
            return false;
        }
        let damage_type = match p.kind {
            ProjectileKind::Arrow { .. } => "minecraft:arrow",
            ProjectileKind::Trident { .. } => "minecraft:trident",
            // `DamageSources.fireball`: `unattributed_fireball` without an owner.
            ProjectileKind::SmallFireball | ProjectileKind::LargeFireball { .. } => {
                if p.owner.is_some() {
                    "minecraft:fireball"
                } else {
                    "minecraft:unattributed_fireball"
                }
            }
            ProjectileKind::WitherSkull { .. } => "minecraft:wither_skull",
            ProjectileKind::WindCharge | ProjectileKind::BreezeWindCharge => {
                "minecraft:wind_charge"
            }
            // `ThrowableProjectile`s hurt with `thrown`, which a stand refuses.
            _ => "minecraft:thrown",
        };
        let causing = match p.owner {
            Some(Who::Player) => Some(Target::Player),
            Some(Who::Mob(owner)) => Some(Target::Mob(owner)),
            None => None,
        };
        if p.arrow.is_none() {
            self.command_damage_stand(id, damage_type, causing);
            return false;
        }
        // AbstractArrow.onHitEntity rolls the arrow's damage (its crit) first.
        let mut arrow = p.clone();
        self.shot_damage(&mut arrow, Some("minecraft:armor_stand"), Who::Mob(id));
        let outcome = if self.command_damage_stand(id, damage_type, causing) {
            EntityHit::Hurt
        } else {
            EntityHit::Refused
        };
        self.finish_arrow_hit(arrow, outcome);
        true
    }
    /// AbstractArrow.onHitEntity on item frame `id`: spent when the frame took
    /// the hit, turned back when a fixed one refused it (true). Not an arrow's
    /// hit on a frame: false.
    pub(in crate::game) fn arrow_hits_frame(&mut self, p: &Projectile, id: u32) -> bool {
        if p.arrow.is_none() || !self.item_frames.iter().any(|f| f.id == id) {
            return false;
        }
        let source = super::super::nonliving_hurt::projectile_by(p);
        let creative = self.creative_source_of(source);
        let damage_type =
            horizon_client::health::damage_type(self.projectile_damage_kind(p), source.is_some());
        let hurt = self.projectile_hurts_frame_from(id, source, creative, damage_type);
        let outcome = if hurt {
            EntityHit::Hurt
        } else {
            EntityHit::Refused
        };
        self.finish_arrow_hit(p.clone(), outcome);
        true
    }
    /// What a projectile can hit: the mobs, the player, the dragon's parts and
    /// the End crystals (under reserved ids, game/dragon.rs), and the vehicles
    /// and item frames.
    pub(in crate::game) fn projectile_targets(&self) -> Vec<(Who, Aabb)> {
        let mut targets: Vec<(Who, Aabb)> = self
            .mobs
            .iter()
            .filter(|m| m.alive())
            .map(|m| (Who::Mob(m.id), m.bounds()))
            .collect();
        if let Some(p) = self.player_view()
            && p.alive
            && !p.hidden
        {
            targets.push((Who::Player, p.bounds));
        }
        targets.extend(
            self.special_targets()
                .into_iter()
                .map(|(id, b)| (Who::Mob(id), b)),
        );
        // Boats, minecarts, primed TNT, item frames and armor stands are
        // pickable for every projectile, so every kind shares this one list.
        targets.extend(self.pickable_object_targets());
        targets
    }

    /// Write stamps of every source `projectile_targets` and guest projectile
    /// target caches read, so a per-entity tick hook rebuilds them only when it
    /// actually mutated a target source.
    pub(in crate::game) fn projectile_target_stamp(&self) -> ProjectileTargetStamp {
        ProjectileTargetStamp {
            mobs: self.mobs.stamp(),
            boats: self.boats.stamp(),
            carts: self.carts.stamp(),
            tnts: self.tnts.stamp(),
            item_frames: self.item_frames.stamp(),
            armor_stands: self.armor_stands.stamp(),
            player: self
                .player_view()
                .filter(|p| p.alive && !p.hidden)
                .map(|p| p.bounds),
            special: self.special_targets(),
            guests: self.lan.as_ref().map_or_else(Vec::new, |h| {
                h.hub
                    .guests
                    .iter()
                    .filter(|g| h.hub.here(g))
                    .map(|g| {
                        (
                            g.conn,
                            g.entity_id as u32,
                            g.position,
                            g.dead,
                            g.spectator() || !g.loaded || h.hub.hidden.contains_key(&g.uuid),
                        )
                    })
                    .collect()
            }),
        }
    }
}

/// Snapshot of projectile target sources' write stamps and live bounds.
#[derive(PartialEq)]
pub(in crate::game) struct ProjectileTargetStamp {
    mobs: horizon_client::join_seq::ListStamp,
    boats: horizon_client::join_seq::ListStamp,
    carts: horizon_client::join_seq::ListStamp,
    tnts: horizon_client::join_seq::ListStamp,
    item_frames: horizon_client::join_seq::ListStamp,
    armor_stands: horizon_client::join_seq::ListStamp,
    player: Option<Aabb>,
    special: Vec<(u32, Aabb)>,
    guests: Vec<(u32, u32, [f64; 3], bool, bool)>,
}

/// Cached projectile hit targets and per-pass entity metadata for `tick_projectiles_now`.
pub(super) struct ProjectileTargetCache {
    pub(super) targets: Vec<(Who, Aabb)>,
    pub(super) cells: horizon_client::projectile_reach::TargetCells,
    pub(super) free_stands: bool,
    pub(super) breezes: Vec<u32>,
    pub(super) has_guests: bool,
    pub(super) guests_due: bool,
    pub(super) targets_guests: Vec<(Who, Aabb)>,
    pub(super) cells_guests: horizon_client::projectile_reach::TargetCells,
    pub(super) guest_entities: Vec<(u32, u32)>,
    pub(super) host_dead: bool,
    pub(super) dead_guests: Vec<u32>,
    /// Their UUIDs, for a pearl linked to a connection its thrower has left since.
    pub(super) dead_guest_uuids: Vec<[i32; 4]>,
}

impl Game<'_> {
    /// Builds the projectile hit target cache for one tick (or rebuilds it after
    /// a per-entity hook mutated a target source).
    pub(super) fn projectile_target_cache(&self) -> ProjectileTargetCache {
        let targets = self.projectile_targets();
        let free_stands = self
            .armor_stands
            .iter()
            .any(|a| a.no_physics.unwrap_or(a.marker || a.no_gravity));
        let breezes: Vec<u32> = self
            .mobs
            .iter()
            .filter(|m| m.alive() && m.species() == horizon_client::mobs::Species::Breeze)
            .map(|m| m.id)
            .collect();
        let has_guests = self.lan_has_projectile_targets();
        let lazy = has_guests && self.lan_projectile_guests_lazy();
        let (targets_guests, cells_guests) = if has_guests && !lazy {
            self.lan_projectile_guest_cells(&targets)
        } else {
            Default::default()
        };
        let cells = horizon_client::projectile_reach::TargetCells::new(&targets);
        let guest_entities = self.lan_guest_entities();
        let host_dead = self.player_view().is_some_and(|p| !p.alive);
        let (dead_guests, dead_guest_uuids) =
            self.lan.as_ref().map_or_else(Default::default, |h| {
                let dead = h.hub.guests.iter().filter(|g| g.dead);
                dead.map(|g| (g.conn, horizon_client::lan::playerdata::uuid_ints(g.uuid)))
                    .unzip()
            });
        ProjectileTargetCache {
            targets,
            cells,
            free_stands,
            breezes,
            has_guests,
            guests_due: lazy,
            targets_guests,
            cells_guests,
            guest_entities,
            host_dead,
            dead_guests,
            dead_guest_uuids,
        }
    }

    /// Runs batch `entity_tick_pre` for non-`entity_tick_each` projectiles before
    /// `self.creatures.projectiles.lift()`, returning the round and whether any
    /// eligible projectile needs per-entity Pre/Post delivery.
    pub(super) fn native_projectile_pre_batch(
        &mut self,
        ticking: &impl Fn(i32, i32) -> bool,
        lo: horizon_client::join_seq::JoinSeq,
        hi: horizon_client::join_seq::JoinSeq,
    ) -> (super::super::native_ticks::TickRound, bool) {
        let mut round = self.native_tick_round();
        if round.is_listening() {
            let mut i = 0;
            while let Some(p) = self.creatures.projectiles.get(i) {
                let (id, join, at, kind) = (p.id, p.join, p.position, p.entity_type());
                if join >= lo
                    && join < hi
                    && !self.entity_joined_this_pass(id)
                    && ticking(at.x.floor() as i32, at.z.floor() as i32)
                    && !round.each(kind)
                {
                    self.creatures.projectiles.update(i, |p| p.previous = at);
                    let before_stamp = self.creatures.projectiles.stamp();
                    self.native_tick_pre_batch(
                        &mut round,
                        id,
                        super::super::native_ticks::TickKind::Fixed(kind),
                    );
                    if self.creatures.projectiles.stamp() != before_stamp {
                        i = self
                            .creatures
                            .projectiles
                            .iter()
                            .position(|p| !self.entity_joined_this_pass(p.id) && p.join > join)
                            .unwrap_or(self.creatures.projectiles.len());
                        continue;
                    }
                }
                i += 1;
            }
        }
        let has_each = round.has_each()
            && self.creatures.projectiles.iter().any(|p| {
                p.join >= lo
                    && p.join < hi
                    && !self.entity_joined_this_pass(p.id)
                    && round.each(p.entity_type())
            });
        (round, has_each)
    }

    /// Hands the lifted projectile list back to `self.creatures.projectiles` for a
    /// per-entity hook, lifts it again afterwards, and remaps loop state or rebuilds
    /// target caches only when the hook mutated them. Returns whether the projectile
    /// list changed membership or order.
    pub(super) fn projectile_yield_each(
        &mut self,
        projectiles: &mut horizon_client::join_seq::JoinList<Projectile, false>,
        proj_ids: &mut Vec<u32>,
        keep_flags: &mut Vec<bool>,
        impacts: &mut Vec<super::super::native_projectiles::Impact>,
        cache: &mut ProjectileTargetCache,
        fire: impl FnOnce(&mut Self),
    ) -> bool {
        let pass = projectiles.take_owned_pass();
        self.creatures
            .projectiles
            .restore(pass, horizon_client::join_seq::RestoreOrder::SpawnsFirst);
        let proj_stamp = self.creatures.projectiles.stamp();
        let target_stamp = self.projectile_target_stamp();
        fire(self);
        let proj_changed = self.creatures.projectiles.stamp() != proj_stamp;
        let targets_changed = self.projectile_target_stamp() != target_stamp;
        *projectiles = self.creatures.projectiles.lift();
        let reordered = proj_changed
            && !proj_ids
                .iter()
                .copied()
                .eq(projectiles.iter().map(|p| p.id));
        if reordered {
            let indices: std::collections::HashMap<_, _> = projectiles
                .iter()
                .enumerate()
                .map(|(i, p)| (p.id, i))
                .collect();
            let mut new_keep = vec![true; projectiles.len()];
            for (id, &keep) in proj_ids.iter().zip(keep_flags.iter()) {
                if let Some(&i) = indices.get(id) {
                    new_keep[i] = keep;
                }
            }
            impacts.retain_mut(|imp| {
                let Some(&i) = indices.get(&proj_ids[imp.index]) else {
                    return false;
                };
                imp.index = i;
                true
            });
            *keep_flags = new_keep;
            proj_ids.clear();
            proj_ids.extend(projectiles.iter().map(|p| p.id));
        }
        if targets_changed {
            *cache = self.projectile_target_cache();
        }
        reordered
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_client::entities::ArmorStand;

    /// `ShulkerBullet.canHitEntity`: super's check and `!entity.noPhysics`.
    /// A bullet flies through a stand whose effective `noPhysics` holds —
    /// written `true` even without no-gravity, or no-gravity with none
    /// written — but hits one written `false` under no-gravity, and an
    /// arrow still hits every stand.
    #[test]
    #[ignore = "daily"]
    fn a_shulker_bullet_flies_through_no_physics_stands_but_an_arrow_hits_them() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let stand = |id, no_gravity, no_physics: Option<bool>| {
                let mut a = ArmorStand::new(id, Vec3::new(f64::from(id), 64.0, 0.0), 0.0);
                a.no_gravity = no_gravity;
                a.no_physics = no_physics;
                a
            };
            game.armor_stands.extend([
                stand(1, false, None),
                stand(2, true, None),
                stand(3, false, Some(true)),
                stand(4, true, Some(false)),
            ]);
            let targets = |game: &Game<'_>| {
                game.armor_stands
                    .iter()
                    .map(|a| (Who::Mob(a.id), a.bounds()))
                    .collect::<Vec<_>>()
            };
            let ids = |list: &[(Who, Aabb)]| {
                list.iter()
                    .filter_map(|(who, _)| match who {
                        Who::Mob(id) => Some(*id),
                        Who::Player => None,
                    })
                    .collect::<Vec<_>>()
            };
            let bullet = ProjectileKind::ShulkerBullet {
                target: None,
                dir: None,
                steps: 0,
                delta: [0.0; 3],
                seed: 0,
            };
            let mut bullet_targets = targets(game);
            game.drop_no_physics_stands(&bullet, &mut bullet_targets);
            assert_eq!(
                ids(&bullet_targets),
                [1, 4],
                "the bullet keeps the stands with physics, drops the rest"
            );
            let mut arrow_targets = targets(game);
            game.drop_no_physics_stands(
                &ProjectileKind::Arrow {
                    base_damage: 2.0,
                    critical: false,
                    effect: None,
                },
                &mut arrow_targets,
            );
            assert_eq!(ids(&arrow_targets), [1, 2, 3, 4], "an arrow hits them all");
        });
    }
}
