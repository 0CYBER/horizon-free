//! A player's spear on the other players of a server: the charge
//! (`KineticWeapon.damageEntities`) and the jab (`PiercingWeapon.attack`)
//! stab every living entity along the view, players too. The stab is worked
//! out as the attacker in their turn (`Player.stabAttack`'s damage, magic
//! boost and pushes), lands on the victim like a player's melee blow once the
//! hub is back (`lan_pvp`), and the attacker's side of a landed stab
//! (`attackVisualEffects`, `itemAttackInteraction`, `damageStatsAndHearts`,
//! the exhaustion, and the hit's feedback) follows as the attacker again.
use super::{Game, lan_pvp::Victim};
use horizon_client::{
    first_person::Hand, health::HurtSource, items::ItemStack, spear::Kinetic, text::Text,
};
use horizon_core::geometry::{Aabb, Vec3};

/// Another player a spear can reach in the acting player's turn, taken from
/// the hub before it: `PiercingWeapon.canHitEntity` holds for them.
#[derive(Clone, Copy)]
pub(super) struct StabPlayer {
    pub(super) conn: u32,
    pub(super) entity_id: i32,
    pub(super) bounds: Aabb,
    /// `getKnownSpeed`: the movement their client reported, per tick.
    pub(super) movement: Vec3,
}

/// Whether the stack a guest uses (`slot` of its inventory, or the offhand)
/// is a spear: of all the items in use, only a spear's use tick
/// (`KineticWeapon.damageEntities`) stabs the other players. A use goes on
/// only with the item it began with (`isSameItem`), so a use of anything else
/// never reaches a spear's tick.
pub(super) fn uses_spear(
    inventory: &[Option<horizon_client::items::ItemStack>],
    offhand: Option<&horizon_client::items::ItemStack>,
    slot: usize,
) -> bool {
    let stack = if slot == super::shield::OFFHAND_SLOT {
        offhand
    } else {
        inventory.get(slot).and_then(Option::as_ref)
    };
    stack.is_some_and(|s| horizon_client::spear::Kinetic::of(&s.item).is_some())
}

/// One stab on a player, as the attacker worked it out.
pub(super) struct PlayerStab {
    victim: u32,
    /// The damage after the enchantments (and the attack strength when the
    /// spear isn't in use); 0 when the stab deals none.
    amount: f32,
    deals_damage: bool,
    deals_knockback: bool,
    dismounts: bool,
    /// `magicBoost > 0`: the enchantments added damage.
    magic: bool,
    from: [f64; 3],
    /// `getKnockback`'s enchanted strength, and the attacker's yaw as a direction.
    knockback: (f32, f64, f64),
    disable_blocking: f32,
    item: Option<Text>,
    ignite: f32,
    /// `Player.stabAttack`'s captured `weaponItem` (`getItemBySlot(slot)` at
    /// the stab's start): the attacker's side of this stab reads this stack,
    /// not whatever the hand holds when the stab lands.
    weapon: Option<ItemStack>,
    /// The hand that supplied `weapon`: an offhand charge captures (and
    /// wears and breaks) the offhand stack, even though the main hand is
    /// acting again by the time the stab lands.
    hand: Hand,
}

/// The stabs of one charge tick or one jab on players.
pub(super) struct StabBatch {
    /// The stabbing guest.
    attacker: u32,
    kinetic: Kinetic,
    /// A charge's tick (its hit feedback), else a jab (its hit sound).
    charge: bool,
    /// Whether a mob stabbed in the same tick gave the feedback already.
    felt: bool,
    stabs: Vec<PlayerStab>,
}

/// What a landed stab did to the victim.
struct Landed {
    hurt: bool,
    /// The stab's enchantments added damage (the magic crit).
    magic: bool,
    /// `stabAttack`'s result: hurt, pushed or dismounted.
    affected: bool,
    /// Health lost, for `damageStatsAndHearts`.
    actual: f32,
    id: i32,
    feet: [f64; 3],
    width: f64,
    height: f64,
    /// The stab's captured weapon stack (see `PlayerStab::weapon`).
    weapon: Option<ItemStack>,
    /// The hand that supplied `weapon` (see `PlayerStab::hand`).
    hand: Hand,
}

/// A spear's push on a player as the native hooks name it.
const SPEAR_SOURCE: HurtSource<'static> = HurtSource {
    damage_type: "minecraft:spear",
    causing: 0,
    direct: 0,
    position: None,
};

impl Game<'_> {
    /// The players the guest `actor` could stab now: in their level, placed,
    /// alive and no spectators (`canBeHitByProjectile`), not invulnerable to
    /// a piercing weapon, allowed by `canHarmPlayer` (the `pvp` game rule and
    /// the victim's team), and not sharing the attacker's root vehicle
    /// (`PiercingWeapon.canHitEntity`'s `isPassengerOfSameVehicle`).
    pub(super) fn stab_players_for(&self, actor: u32) -> Vec<StabPlayer> {
        let Some(host) = self.lan.as_ref() else {
            return Vec::new();
        };
        let board = &self.score.board;
        let Some(attacker) = host.hub.guest(actor).filter(|_| {
            self.ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::PVP)
        }) else {
            return Vec::new();
        };
        let own_team = board.players_team(&attacker.name);
        let own = (attacker.entity_id as u32, attacker.vehicle);
        host.hub
            .guests
            .iter()
            .filter(|g| {
                g.conn != actor
                    && host.hub.here(g)
                    && g.placed
                    && g.loaded
                    && !g.dead
                    && !g.spectator()
                    && g.motion.as_ref().is_none_or(|m| {
                        !m.health.permanently_invulnerable && m.health.invulnerable_time <= 0
                    })
                    && !super::spear::shares_root_vehicle(
                        &self.mobs,
                        own,
                        (g.entity_id as u32, g.vehicle),
                    )
                    && horizon_client::scoreboard::teams_allow_damage(
                        board.players_team(&g.name),
                        own_team,
                    )
            })
            .map(|g| {
                let [x, y, z] = g.known_movement;
                StabPlayer {
                    conn: g.conn,
                    entity_id: g.entity_id,
                    bounds: g.bounds(),
                    movement: Vec3::new(x, y, z),
                }
            })
            .collect()
    }

    /// The attacker's side of `Player.stabAttack` on the player `target`
    /// (an index in `stab_players`), queued to land once the hub is back.
    pub(super) fn queue_player_stab(
        &mut self,
        target: usize,
        base_damage: f32,
        deals_damage: bool,
        deals_knockback: bool,
        dismounts: bool,
        hand: Hand,
    ) -> Option<PlayerStab> {
        let candidate = *self.stab_players.get(target)?;
        let victim = candidate.conn;
        let at = self.lan.as_ref()?.hub.guest(victim)?.position;
        if !self.secondary_attack_allowed(
            self.lan_acting,
            candidate.entity_id,
            "minecraft:player",
            at,
        ) {
            return None;
        }
        let from = self
            .player
            .as_ref()
            .map(|p| [p.position.x, p.position.y, p.position.z])?;
        let magic_boost = self.enchant_damage_bonus(
            "minecraft:player",
            Some(self.stab_players[target].entity_id as u32),
        );
        let (base_damage, magic_boost) = if self.stab_scales(hand) {
            let scale = self.attack_strength_scale();
            (
                base_damage * (0.2 + scale * scale * 0.8),
                magic_boost * scale,
            )
        } else {
            (base_damage, magic_boost)
        };
        let amount = if deals_damage {
            base_damage + magic_boost
        } else {
            0.0
        };
        let (xd, zd) = self.extra_knockback_direction();
        let strength = if deals_knockback {
            // causeExtraKnockback twice: the attacker's own 0.6 horizontal
            // slowdown and sprint stop with the 0.4 push and with the
            // weapon's Knockback, when there is any.
            let (strength, _) = self.extra_knockback(
                "minecraft:player",
                self.lan
                    .as_ref()
                    .and_then(|host| host.hub.guest(victim))
                    .map(|g| g.position),
                0.0,
            );
            self.special_attack_slowdown(0.4);
            if strength > 0.0 {
                self.special_attack_slowdown(strength);
            }
            strength
        } else {
            0.0
        };
        // LivingEntity.getSecondsToDisableBlocking: none while an item is in use.
        let disable_blocking = if self.using.is_some() {
            0.0
        } else {
            self.held()
                .map_or(0.0, |stack| self.items().weapon_disable_blocking(stack))
        };
        // `Player.stabAttack`: `!target.is(CANNOT_BE_DISMOUNTED_BY_ITEM_USAGE)`; the
        // cleared outcome is what lands (`land_player_stab` reads `dismounts`).
        let dismounts = dismounts && !self.player_cannot_be_dismounted_by_item_usage();
        Some(PlayerStab {
            victim,
            amount,
            deals_damage,
            deals_knockback,
            dismounts,
            magic: magic_boost > 0.0,
            from,
            knockback: (strength, xd, zd),
            disable_blocking,
            item: self.main_hand_custom_name(),
            ignite: self.weapon_ignite_seconds(
                self.lan
                    .as_ref()
                    .and_then(|host| host.hub.guest(victim))
                    .map(|g| g.position),
            ),
            weapon: self.held().cloned(),
            hand: self.hand,
        })
    }

    /// Keeps a guest's charge tick's or jab's stabs on players: they land
    /// once the guest's turn ends and the hub is back (`land_player_stabs`).
    pub(super) fn keep_player_stabs(
        &mut self,
        kinetic: Kinetic,
        charge: bool,
        felt: bool,
        stabs: Vec<PlayerStab>,
    ) {
        let Some(attacker) = self.lan_acting.filter(|_| !stabs.is_empty()) else {
            return;
        };
        self.player_stabs.push(StabBatch {
            attacker,
            kinetic,
            charge,
            felt,
            stabs,
        });
    }

    /// The queued stabs on players landing, each then followed by the
    /// attacker's side of a stab that affected its victim.
    pub(super) fn land_player_stabs(&mut self) {
        for batch in std::mem::take(&mut self.player_stabs) {
            let landed: Vec<Landed> = (batch.stabs.iter())
                .filter_map(|s| self.land_player_stab(batch.attacker, s))
                .collect();
            self.as_guest(batch.attacker, |g| g.after_player_stabs(&batch, &landed));
        }
    }

    /// `stabAttack`'s hurt, pushes and dismount on the victim, then
    /// `awardKillScore` and the victim's thorns. None when the victim has gone.
    fn land_player_stab(&mut self, attacker: u32, s: &PlayerStab) -> Option<Landed> {
        let victim = Victim::Guest(s.victim);
        let host = self.lan.as_ref()?;
        let g = host.hub.guest(s.victim).filter(|g| !g.dead)?;
        let id = g.entity_id;
        let (attacker_id, attacker_name) = host
            .hub
            .guest(attacker)
            .map(|a| (a.entity_id, self.player_text(&a.name, a.uuid)))?;
        let attack = self.attack_of(attacker_id);
        let land = |g: &mut Self| {
            g.with_attack(attack.clone(), |g| {
                g.combat.player_attacker = Some((s.from, s.disable_blocking));
                g.note_player_attacker(
                    "minecraft:spear",
                    attacker_id as u32,
                    attacker_name.clone(),
                    s.item.clone(),
                );
                let health = |g: &Self| g.player.as_ref().map_or(0.0, |p| p.health.health());
                let old_health = health(g);
                let hurt =
                    s.deals_damage && { g.mob_hits_player(s.amount, s.from, "minecraft:spear") };
                g.combat.player_attacker = None;
                // causeExtraKnockback: a push of 0.4, then the weapon's Knockback,
                // whether or not the hurt went through.
                let (strength, xd, zd) = s.knockback;
                if s.deals_knockback {
                    g.knock_back_player_full(0.4, xd, zd, SPEAR_SOURCE, &attack, s.amount, false);
                    if strength > 0.0 {
                        g.knock_back_player_full(
                            f64::from(strength),
                            xd,
                            zd,
                            SPEAR_SOURCE,
                            &attack,
                            s.amount,
                            true,
                        );
                    }
                }
                if hurt
                    && s.ignite > 0.0
                    && let Some(p) = g.player.as_mut()
                {
                    let _ = p.ignite_for_ticks((s.ignite * 20.0) as i32);
                }
                let dismounted = s.dismounts && g.riding.is_some();
                if dismounted {
                    g.stop_riding();
                }
                let thorns = if hurt { g.thorns_damage() } else { Vec::new() };
                let (feet, width, height) = g.player.as_ref().map_or(([0.0; 3], 0.6, 1.8), |p| {
                    (
                        [p.position.x, p.position.y, p.position.z],
                        f64::from(p.dimensions.width),
                        f64::from(p.dimensions.height),
                    )
                });
                let landed = Landed {
                    hurt,
                    magic: s.magic,
                    affected: hurt || s.deals_knockback || dismounted,
                    actual: old_health - health(g),
                    id,
                    feet,
                    width,
                    height,
                    weapon: s.weapon.clone(),
                    hand: s.hand,
                };
                (landed, thorns)
            })
        };
        let (landed, thorns) = self.guest_struck_by(s.victim, land)?;
        self.pvp_aftermath(victim, Some(attacker), thorns);
        Some(landed)
    }

    /// The attacker's side of the stabs that affected their victims
    /// (`stabAttack` past its hurt), then the charge's hit feedback
    /// (`broadcastEntityEvent(player, 2)`) or the jab's hit sound when no
    /// mob's stab gave it already.
    fn after_player_stabs(&mut self, batch: &StabBatch, landed: &[Landed]) {
        let mut affected = false;
        // Once wear (or a post-attack effect) breaks or replaces the captured
        // weapon in its own hand, a later stab's `Player.stabAttack` would
        // capture the empty hand in vanilla, so its weapon side does not run.
        let mut weapon_gone = false;
        for l in landed.iter().filter(|l| l.affected) {
            affected = true;
            // attackVisualEffects: no attack sound, the enchantments' magic crit.
            if l.magic {
                self.critical_hit(self.lan_acting, l.id, l.feet, l.width, l.height, true);
            }
            self.set_player_hurt_target(Some(l.id as u32));
            // itemAttackInteraction on the stack `stabAttack` captured for
            // this stab: hurtEnemy (statistic, wear), and the post-attack
            // enchantments when the target was hurt.
            if l.hurt
                && let Some(stack) = &l.weapon
            {
                self.dispatch_weapon_post_attack(
                    stack,
                    self.own_entity_id() as u32,
                    "minecraft:player",
                    l.id as u32,
                    "minecraft:player",
                    Some(l.feet),
                    "minecraft:spear",
                    None,
                );
            }
            if !weapon_gone && let Some(stack) = &l.weapon {
                self.award_stat("used", &stack.item, 1);
                if l.hurt {
                    self.post_attack_bursts(
                        stack,
                        "minecraft:player",
                        Some(l.feet),
                        Some("minecraft:player"),
                        "minecraft:player",
                    );
                }
                // The wear and the break check run in the hand that supplied
                // the captured stack, and only while that hand still holds
                // it: wearing whatever now sits there would damage the
                // replacement stack vanilla never touched for this stab.
                weapon_gone = self.with_hand(l.hand, |g| {
                    if g.held().is_some_and(|held| held.item == stack.item) {
                        g.weapon_wear(stack);
                    }
                    !g.held().is_some_and(|held| held.item == stack.item)
                });
            }
            self.damage_stats_and_hearts(l.actual, l.feet, l.height);
            if let Some(p) = self.player.as_mut()
                && !self.creative
            {
                p.cause_food_exhaustion(0.1);
            }
        }
        if !affected || batch.felt {
            return;
        }
        if batch.charge {
            self.spear_hit_feedback(&batch.kinetic);
        } else {
            self.play_at_feet(batch.kinetic.hit_sound);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn landed(weapon: Option<ItemStack>, hand: Hand) -> Landed {
        Landed {
            hurt: false,
            magic: false,
            affected: true,
            actual: 0.0,
            id: 7,
            feet: [0.0, 64.0, 0.0],
            width: 0.6,
            height: 1.8,
            weapon,
            hand,
        }
    }

    fn batch() -> StabBatch {
        StabBatch {
            attacker: 12,
            kinetic: Kinetic::of("minecraft:iron_spear").unwrap(),
            charge: true,
            felt: true,
            stabs: Vec::new(),
        }
    }

    /// `Player.stabAttack` captures its weapon at the stab's start, so when
    /// the hand holds something else by the time the stab lands, the used
    /// statistic and its wear still belong to the captured spear; the next
    /// stab in the batch captures the empty (replaced) hand in vanilla and
    /// counts nothing more.
    #[test]
    #[ignore = "daily"]
    fn player_stab_awards_the_captured_weapon_not_the_swapped_hand() {
        let mut resources = None;
        let mut game = crate::game::native_machines::tests::server_game(&mut resources);
        game.creative = false;
        *game.held_mut() = Some(ItemStack::new("minecraft:stick", 1));
        let spear = ItemStack::new("minecraft:iron_spear", 1);
        let landed = [
            landed(Some(spear.clone()), Hand::Main),
            landed(Some(spear), Hand::Main),
        ];
        game.after_player_stabs(&batch(), &landed);
        assert_eq!(game.stats.get("used", "minecraft:iron_spear"), 1);
        assert_eq!(game.stats.get("used", "minecraft:stick"), 0);
    }

    /// A spear that breaks on the first stab's wear is the emptied stack for
    /// the next stab in vanilla: one used count for the batch, not one per
    /// victim.
    #[test]
    #[ignore = "daily"]
    fn player_stab_breaking_its_spear_counts_once_for_the_batch() {
        let mut resources = None;
        let mut game = crate::game::native_machines::tests::server_game(&mut resources);
        game.creative = false;
        let max_damage = game.items().get("minecraft:iron_spear").unwrap().max_damage;
        let mut spear = ItemStack::new("minecraft:iron_spear", 1);
        spear.damage = max_damage - 1;
        *game.held_mut() = Some(spear.clone());
        let landed = [
            landed(Some(spear.clone()), Hand::Main),
            landed(Some(spear), Hand::Main),
        ];
        game.after_player_stabs(&batch(), &landed);
        assert!(game.held().is_none());
        assert_eq!(game.stats.get("used", "minecraft:iron_spear"), 1);
    }

    /// An offhand charge captures the offhand spear, so its wear breaks that
    /// stack — not the sword now in the acting main hand — and the batch
    /// counts one use for the broken offhand spear.
    #[test]
    #[ignore = "daily"]
    fn player_stab_breaking_its_offhand_spear_wears_no_main_hand() {
        let mut resources = None;
        let mut game = crate::game::native_machines::tests::server_game(&mut resources);
        game.creative = false;
        let max_damage = game.items().get("minecraft:iron_spear").unwrap().max_damage;
        let mut spear = ItemStack::new("minecraft:iron_spear", 1);
        spear.damage = max_damage - 1;
        let sword = ItemStack::new("minecraft:iron_sword", 1);
        *game.held_mut() = Some(sword);
        game.offhand = Some(spear.clone());
        let landed = [
            landed(Some(spear.clone()), Hand::Off),
            landed(Some(spear), Hand::Off),
        ];
        game.after_player_stabs(&batch(), &landed);
        assert!(game.offhand.is_none());
        assert_eq!(game.held().map(|held| held.damage), Some(0));
        assert_eq!(game.stats.get("used", "minecraft:iron_spear"), 1);
        assert_eq!(game.stats.get("used", "minecraft:iron_sword"), 0);
    }
}
