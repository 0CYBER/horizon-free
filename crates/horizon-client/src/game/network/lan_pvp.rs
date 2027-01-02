//! Players hitting players on a server (`Player.attack` on a player). The hit
//! is worked out as the attacker (weapon, attack strength, critical hit,
//! enchantments, a mace's smash) and lands on the victim like any player
//! attack (blocking, armour, knockback), when the `pvp` game rule allows it
//! (`ServerPlayer.canHarmPlayer`, `isPvpAllowed`). A player's arrow on
//! another player lands the same way.
use super::{
    Game,
    lan_mobs::guest_bounds,
    mace::{PlayerTarget, Spared},
};
use horizon_client::enchant::EffectContext;

use horizon_client::{
    Result,
    health::HurtSource,
    mobs::Who,
    projectiles::{Hit, Projectile, ProjectileKind},
    text::Text,
};
use horizon_core::geometry::{Aabb, Vec3};
use horizon_protocol::packets::play::{self, Clientbound as C};

/// The player projectiles whose hit on another player mods may refuse (`AttackEntity`), the same
/// for a host and a guest: those that hurt or push. A pearl asks in `pearl_player_contact`.
pub(super) fn asks_to_hurt_players(kind: &ProjectileKind) -> bool {
    matches!(
        kind,
        ProjectileKind::Arrow { .. }
            | ProjectileKind::Snowball
            | ProjectileKind::IceBall
            | ProjectileKind::Thrown(_)
            | ProjectileKind::WindCharge
    )
}

/// The player projectiles that meet other players: arrows (their hurt), and
/// snowballs, eggs and mods' thrown types, which break on them
/// (`Player.hurtServer` takes no 0 damage), and splash and lingering potions
/// and experience bottles, which splash where they hit a player
/// (`AbstractThrownPotion.onHitEntity`): thrown straight up on a served
/// world they break on their thrower falling back, where before they flew
/// past every player to the ground (#20451). Wind charges burst on contact
/// and pearls take their owner to the impact.
pub(super) fn meets_players(kind: &ProjectileKind) -> bool {
    matches!(
        kind,
        ProjectileKind::Arrow { .. }
            | ProjectileKind::WindCharge
            | ProjectileKind::EnderPearl
            | ProjectileKind::Snowball
            | ProjectileKind::IceBall
            | ProjectileKind::Egg
            | ProjectileKind::Potion(..)
            | ProjectileKind::ExperienceBottle
            | ProjectileKind::Thrown(_)
    )
}

/// Whether a sweep from `from` with the box `hit_box` reaches the guest: close (the distance first, which rules out
/// all but the few nearby before the level's name is compared), in the level, loaded, alive, not a spectator, not the
/// attacker, and its box meets the sweep's.
fn guest_swept(
    host: &super::lan::LanHost,
    g: &horizon_client::lan::guest::Guest,
    from: Vec3,
    hit_box: Aabb,
    attacker: Option<u32>,
) -> bool {
    Vec3::new(g.position[0], g.position[1], g.position[2]).distance_squared(from) < 9.0
        && host.hub.here(g)
        && g.loaded
        && !g.dead
        && !g.spectator()
        && attacker != Some(g.conn)
        && attacker
            .and_then(|c| host.hub.guest(c))
            .is_none_or(|a| host.hub.guests_can_melee(a, g))
        && guest_bounds(g).intersects(hit_box)
}

/// The rows of the guests a sweep reaches, in row order. Only the rows whose box meets the sweep's box can pass
/// the test (its last term): the hub's box index names them, so a sweep does not walk every guest.
pub(super) fn swept_guests(
    host: &super::lan::LanHost,
    from: Vec3,
    hit_box: Aabb,
    attacker: Option<u32>,
) -> Vec<usize> {
    let mut rows = Vec::new();
    host.hub
        .guests
        .each_meeting(hit_box, |row, _| rows.push(row));
    rows.sort_unstable();
    rows.dedup();
    rows.retain(|&row| guest_swept(host, &host.hub.guests[row], from, hit_box, attacker));
    rows
}

/// [`swept_guests`] from a walk over every guest: the reference the box index is compared with.
#[cfg(test)]
pub(super) fn swept_guests_walk(
    host: &super::lan::LanHost,
    from: Vec3,
    hit_box: Aabb,
    attacker: Option<u32>,
) -> Vec<usize> {
    host.hub
        .guests
        .iter()
        .enumerate()
        .filter(|(_, g)| guest_swept(host, g, from, hit_box, attacker))
        .map(|(row, _)| row)
        .collect()
}

/// Who a player's attack lands on: a player by connection.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Victim {
    Guest(u32),
}

impl Victim {
    fn conn(self) -> Option<u32> {
        let Victim::Guest(conn) = self;
        Some(conn)
    }
}

/// The attacker's side of the hit.
pub(super) struct Strike {
    /// The attacking guest, kept after their turn through `as_guest` ends.
    attacker: Option<u32>,
    /// The attacker's creative mode: their hit passes the victim's
    /// invulnerability (`DamageSource.isCreativePlayer`, arismoko/horizon#916).
    creative: bool,
    amount: f32,
    scale: f32,
    crit: bool,
    /// `Player.attack`'s `magicBoost > 0`: the enchantments added damage.
    magic: bool,
    from: [f64; 3],
    /// `getSecondsToDisableBlocking` of the attacker's weapon.
    disable_blocking: f32,
    /// `Player.attack`'s damage source: `player_attack`, or `mace_smash` for a mace after a fall
    /// (the weapon's own `damage_type` component first). It names the death message
    /// ("was smashed by") and is what the damage hooks see.
    pub(super) damage_type: String,
    sweep: Option<[f64; 3]>,
    /// `causeExtraKnockback`: its strength and direction (the attacker's
    /// yaw), and whether the hit is a sprinting knockback attack.
    knockback: (f32, f64, f64),
    knockback_attack: bool,
    /// The attacker's team, for the victim's `Player.canHarmPlayer`.
    team: Option<horizon_client::scoreboard::Team>,
    /// The attacker's main-hand item with a custom name, for the death
    /// message's `.item` form.
    item: Option<horizon_client::text::Text>,
    /// The weapon stack taken before the hit (`Player.attack` takes
    /// `getWeaponItem()` before hurt/Thorns).
    pub(super) weapon: Option<horizon_client::items::ItemStack>,
    /// The weapon's `minecraft:ignite` (Fire Aspect) on the victim, in
    /// seconds (`EnchantmentHelper.doPostAttackEffects`).
    ignite: f32,
}

#[cfg(test)]
#[path = "tests/pvp_damage_dealt_tests.rs"]
mod damage_dealt_tests;

#[cfg(test)]
#[path = "tests/player_projectile_tests.rs"]
mod player_projectile_tests;

/// What a player's blow did to the player it hurt, for the attacker's
/// `Player.setLastHurtMob` and `damageStatsAndHearts`.
#[derive(Debug)]
pub(super) struct Dealt {
    /// The victim's entity id.
    pub(super) id: i32,
    /// The health the victim lost (`oldLivingEntityHealth - getHealth()`).
    pub(super) actual: f32,
    /// The victim's feet and height after the hit.
    pub(super) feet: [f64; 3],
    pub(super) height: f64,
}

/// A player's blow on another player as the native hooks name it: the hit's
/// own push and its damage name no attacker yet, so the extra and the sweep's
/// pushes don't either.
const PVP_SOURCE: HurtSource<'static> = HurtSource {
    damage_type: "minecraft:player_attack",
    causing: 0,
    direct: 0,
    position: None,
};

#[cfg(test)]
impl Strike {
    /// A plain blow by guest `attacker`, for the tests that land one.
    pub(super) fn test_blow(attacker: u32) -> Self {
        Self {
            attacker: Some(attacker),
            creative: false,
            amount: 1.0,
            scale: 1.0,
            crit: false,
            magic: false,
            from: [3.0, 64.0, 5.0],
            disable_blocking: 0.0,
            damage_type: "minecraft:player_attack".into(),
            sweep: None,
            knockback: (0.5, 1.0, 0.0),
            knockback_attack: false,
            team: None,
            item: None,
            weapon: None,
            ignite: 0.0,
        }
    }
}

/// The attacker's pre-hit inputs retained until a sweep's actual victim is in place.
#[derive(Clone)]
struct SweepDamage {
    weapon: horizon_client::items::ItemStack,
    attacker: u32,
    base: f32,
    scale: f32,
    damage_type: String,
    direct_motion: Option<(f64, bool)>,
}

/// A sweep attack's reach to the other players (`Player.doSweepAttack`),
/// worked out as the attacker.
#[derive(Clone)]
pub(super) struct Sweep {
    /// The attacking guest (none: the host).
    attacker: Option<u32>,
    /// The attacker's creative mode: their hit passes the victim's
    /// invulnerability (`DamageSource.isCreativePlayer`, arismoko/horizon#916).
    creative: bool,
    from: [f64; 3],
    /// The damage after the enchantments and the attack strength.
    damage: f32,
    /// Custom effects need the actual victim, so keep their pre-hit input until each landing.
    custom_damage: Option<SweepDamage>,
    /// The push along the attacker's yaw.
    knockback: (f64, f64),
    team: Option<horizon_client::scoreboard::Team>,
    /// The target's box grown by (1, 0.25, 1).
    pub(super) hit_box: Aabb,
    /// The entity id of the player the sweep started from, which it spares.
    pub(super) skip: Option<i32>,
    /// The weapon's `minecraft:ignite` (Fire Aspect) on each swept player, in
    /// seconds (`doPostAttackEffects` after a sweep hit lands).
    ignite: f32,
}

impl Strike {
    /// Whether it has extra knockback, which stops the attacker's sprint
    /// once it lands (Player.causeExtraKnockback).
    pub(super) fn stops_sprint(&self) -> bool {
        self.knockback.0 > 0.0
    }
}

impl Game<'_> {
    /// The player a hit landed on, as a mace's smash reads it: where they
    /// stand, whether on the ground, their entity id and UUID.
    pub(super) fn pvp_smash_target(&self, victim: Victim) -> Option<PlayerTarget> {
        let host = self.lan.as_ref()?;
        match victim {
            Victim::Guest(conn) => host.hub.guest(conn).map(|g| {
                let motion = g.motion.as_deref();
                let [x, y, z] = g.position;
                PlayerTarget {
                    entity_id: g.entity_id,
                    uuid: horizon_client::lan::playerdata::uuid_ints(g.uuid),
                    position: motion.map_or(Vec3::new(x, y, z), |p| p.position),
                    on_ground: motion.is_some_and(|p| p.ground.on_ground),
                }
            }),
        }
    }

    /// The player `id` that guest `conn` can attack under the visibility rules.
    pub(super) fn pvp_victim(&self, conn: u32, id: i32) -> Option<Victim> {
        let host = self.lan.as_ref()?;
        let attacker = host.hub.guest(conn)?;
        host.hub
            .guests
            .iter()
            .find(|g| {
                g.entity_id == id
                    && g.conn != conn
                    && host.hub.here(g)
                    && !g.dead
                    && host.hub.guests_can_melee(attacker, g)
            })
            .map(|g| Victim::Guest(g.conn))
    }

    /// `Player.attack`'s `causeFoodExhaustion(0.1F)`, charged to the attacker
    /// (the host, or a guest swapped in) only once the hit hurt the victim.
    pub(super) fn pvp_exhaustion(&mut self) {
        if let Some(p) = self.player.as_mut()
            && !self.creative
        {
            p.cause_food_exhaustion(0.1);
        }
    }

    /// The attacker's side of `Player.attack` (the host, or a guest swapped
    /// in): the damage, the charge reset and the swing. None when the blow has
    /// neither base nor enchantment damage (a bare hand under Weakness):
    /// `Player.attack` then skips the hurt, so the victim's shoulder parrots
    /// stay and no sound plays.
    pub(super) fn pvp_strike(&mut self, victim: u32) -> Option<Strike> {
        // The combat view of the held weapon (`item_combat_stack`) is built once for
        // this strike: its damage, its smash bonus and its damage type take the one view.
        let _strike = horizon_client::stack_memo::strike::StrikeScope::enter();
        let p = self.player.as_ref()?;
        let from = [p.position.x, p.position.y, p.position.z];
        let ((amount, scale, crit, magic), admitted) =
            self.melee_damage_with_admission("minecraft:player", true, Some(victim));
        if !admitted {
            self.attack_ticks = 0;
            self.swing_arm();
            return None;
        }
        let sweep = self.sweep_attack_position(scale, crit, "minecraft:player");
        // The victim's position as ORIGIN, where the hub knows the guest.
        let origin = self.lan.as_ref().and_then(|host| {
            host.hub
                .guests
                .iter()
                .find(|g| g.entity_id == victim as i32)
                .map(|g| g.position)
        });
        let (strength, knockback_attack) = self.extra_knockback("minecraft:player", origin, scale);
        let (xd, zd) = self.extra_knockback_direction();
        self.attack_ticks = 0;
        self.swing_arm();
        // LivingEntity.getSecondsToDisableBlocking: the held weapon's value,
        // none while another item is in use.
        let disable_blocking = if self.using.is_some() {
            0.0
        } else {
            self.held()
                .map_or(0.0, |stack| self.items().weapon_disable_blocking(stack))
        };
        let ignite = self.weapon_ignite_seconds(origin);
        // The attacker's fall as it was when the blow was struck (read before anything resets it).
        let damage_type = {
            let weapon = self.held().map(|held| self.item_combat_stack(held));
            let motion = self
                .player
                .as_ref()
                .map_or((0.0, false), |p| (p.fall_distance, p.fall_flying));
            self.stack_melee_damage_type(weapon.as_ref(), motion, true)
        };
        Some(Strike {
            attacker: self.lan_acting,
            creative: self.creative,
            amount,
            scale,
            crit,
            magic,
            from,
            disable_blocking,
            damage_type,
            sweep,
            knockback: (strength, xd, zd),
            knockback_attack,
            team: self.player_team().cloned(),
            item: self.main_hand_custom_name(),
            weapon: self.held().cloned(),
            ignite,
        })
    }

    /// The held weapon's `minecraft:ignite` (Fire Aspect) seconds on a player
    /// victim (`EnchantmentHelper.doPostAttackEffects`).
    pub(super) fn weapon_ignite_seconds(&mut self, origin: Option<[f64; 3]>) -> f32 {
        let Some(held) = self.held().cloned() else {
            return 0.0;
        };
        let place = self.hit_place(origin);
        let ctx = EffectContext {
            place: Some(&place),
            this: Some("minecraft:player"),
            attacker: Some("minecraft:player"),
            direct_attacker: Some("minecraft:player"),
            is_direct: true,
            items: Some(world_items!(self)),
            // `Enchantment.damageContext`: ORIGIN is the victim's position.
            origin,
            ..Default::default()
        };
        let mut random = self.world.random.clone();
        world_stations!(self).enchantments.ignite_seconds(
            &held.all_enchantments(),
            &ctx,
            &mut random,
        )
    }

    /// The guests by connection, with their entity ids.
    pub(super) fn lan_guest_entities(&self) -> Vec<(u32, u32)> {
        self.lan.as_ref().map_or_else(Vec::new, |host| {
            host.hub
                .guests
                .iter()
                .map(|g| (g.conn, g.entity_id as u32))
                .collect()
        })
    }

    /// The player a player's projectile hit, when it hit one.
    pub(super) fn projectile_pvp_victim(&self, p: &Projectile, hit: Hit) -> Option<Victim> {
        if p.owner != Some(Who::Player)
            || !meets_players(&p.kind)
            || p.kind == ProjectileKind::EnderPearl
        {
            return None;
        }
        let Hit::Entity { who, .. } = hit else {
            return None;
        };
        match who {
            Who::Player => None,
            Who::Mob(id) => self
                .lan
                .as_ref()?
                .hub
                .guests
                .iter()
                .find(|g| g.entity_id as u32 == id)
                .map(|g| Victim::Guest(g.conn)),
        }
    }

    /// `ServerPlayer.canHarmPlayer`: the `pvp` game rule is on, and the
    /// victim's team lets the attacker's hurt it (`Player.canHarmPlayer`:
    /// allies only with friendly fire on).
    pub(in crate::game) fn player_may_harm(
        &self,
        victim: Option<&horizon_client_core::scoreboard::Team>,
        attacker: Option<&horizon_client_core::scoreboard::Team>,
    ) -> bool {
        self.ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::PVP)
            && horizon_client::scoreboard::teams_allow_damage(victim, attacker)
    }

    /// Capture the host's feet before lending the attack hook the guest's body.
    pub(super) fn secondary_hit_on_host_allowed(&mut self, shooter: u32) -> bool {
        let Some(p) = self.player.as_ref() else {
            return true;
        };
        let at = p.position;
        self.secondary_attack_allowed(
            Some(shooter),
            p.entity_id,
            "minecraft:player",
            [at.x, at.y, at.z],
        )
    }

    /// Reuse the victim's feet for claim boundaries, even when the projectile
    /// first overlaps a hitbox that straddles the boundary. Self-hits are not PvP.
    pub(super) fn player_projectile_allowed(&mut self, shooter: Option<u32>, conn: u32) -> bool {
        if shooter == Some(conn) {
            return true;
        }
        let Some(target) = self.lan.as_ref().and_then(|host| host.hub.guest(conn)) else {
            return false;
        };
        self.secondary_attack_allowed(
            shooter,
            target.entity_id,
            "minecraft:player",
            target.position,
        )
    }

    /// A player's projectile on a player: the hit runs as the victim, whose
    /// hurt refuses it when the `pvp` game rule or their teams forbid it
    /// (`ServerPlayer.canHarmPlayer`; `AbstractArrow.onHitEntity` then turns
    /// the arrow back).
    pub(super) fn projectile_hits_player(
        &mut self,
        p: &Projectile,
        hit: Hit,
        victim: Victim,
    ) -> Result<()> {
        let Hit::Entity { at, .. } = hit else {
            return Ok(());
        };
        let Some(host) = self.lan.as_ref() else {
            return self.projectile_hit(p, hit);
        };
        let team_of = |game: &Self, name: &str| game.score.board.players_team(name).cloned();
        let attacker = match p.guest {
            Some(conn) => host.hub.guest(conn).and_then(|g| team_of(self, &g.name)),
            None => self.player_team().cloned(),
        };
        let target = match victim {
            Victim::Guest(conn) => host.hub.guest(conn).and_then(|g| team_of(self, &g.name)),
        };
        let Victim::Guest(conn) = victim;
        let refused = !self.player_may_harm(target.as_ref(), attacker.as_ref())
            || (asks_to_hurt_players(&p.kind) && !self.player_projectile_allowed(p.guest, conn));
        let on_player = Hit::Entity {
            who: Who::Player,
            at,
        };
        // A guest shooter's record remains available during the victim's
        // turn. The host's is swapped out, so record their arrow or wind charge here.
        if p.guest.is_none()
            && matches!(
                p.kind,
                ProjectileKind::Arrow { .. } | ProjectileKind::WindCharge
            )
            && let Hit::Entity {
                who: Who::Mob(id), ..
            } = hit
        {
            self.remember_projectile_target(p, Some(id));
        }
        let shooter = self.player_attacker(p.guest);
        let effect_attacker = self
            .player_entity_id_by_connection(p.guest)
            .map(|id| id as u32);
        let result = match victim {
            Victim::Guest(conn) => self.guest_hit_by(conn, |g| {
                g.combat.refuse_player_hit = refused;
                g.combat.projectile_attacker = shooter;
                let saved_effect_attacker = std::mem::replace(
                    &mut g.combat.enchantment_projectile_attacker,
                    effect_attacker,
                );
                g.combat.arrow_hurt_player = false;
                let r = g.projectile_hit(p, on_player);
                g.combat.refuse_player_hit = false;
                g.combat.projectile_attacker = None;
                g.combat.enchantment_projectile_attacker = saved_effect_attacker;
                (r, std::mem::take(&mut g.combat.arrow_hurt_player))
            }),
        };
        let (result, hurt) = match result {
            Some((r, hurt)) => (Some(r), hurt),
            None => (None, false),
        };
        // AbstractArrow.onHitEntity: an arrow that hurt a player sends its
        // shooter, a ServerPlayer other than that player, PLAY_ARROW_HIT_SOUND
        // (game event 6), the ding their client plays, unless the arrow is silent.
        if hurt
            && !self.entity_silent(p.id)
            && let Some(shooter) = p.guest.filter(|&s| Some(s) != victim.conn())
            && let Some(host) = self.lan.as_ref()
        {
            host.hub.send_to(
                shooter,
                &C::GameEvent(play::GameEvent {
                    event: 6,
                    param: 0.0,
                }),
            );
        }
        result.unwrap_or(Ok(()))
    }

    pub(super) fn player_attacker(&self, conn: Option<u32>) -> Option<(u32, Text)> {
        match conn {
            Some(conn) => {
                let g = self.lan.as_ref()?.hub.guest(conn)?;
                Some((g.entity_id as u32, self.player_text(&g.name, g.uuid)))
            }
            None => None,
        }
    }

    /// The hit landing on the victim with its extra knockback, then the
    /// attacker's attack sound. What it did to the victim, when it hurt them.
    pub(super) fn pvp_land(&mut self, victim: Victim, s: &Strike) -> Option<Dealt> {
        let host = self.lan.as_ref()?;
        let (victim_id, team) = match victim {
            Victim::Guest(conn) => {
                let g = host.hub.guest(conn);
                (
                    g.map_or(-1, |g| g.entity_id),
                    g.and_then(|g| self.score.board.players_team(&g.name)),
                )
            }
        };
        let harm = self.player_may_harm(team, s.team.as_ref());
        if s.knockback_attack {
            self.audio.play(
                "minecraft:entity.player.attack.knockback",
                Some(s.from),
                1.0,
                1.0,
            );
        }
        // Player.attack: the hurt (with its knockback away from the
        // attacker), then causeExtraKnockback along the attacker's yaw.
        // CombatTracker: the attacking player is the death message's killer.
        // Without it the message is built with one argument and a template
        // that names a killer ("%1$s was slain by %2$s") shows as written.
        let attacker_note = s.attacker.and_then(|conn| {
            host.hub
                .guest(conn)
                .map(|a| (a.entity_id, self.player_text(&a.name, a.uuid)))
        });
        let attacker_id = self.player.as_ref().map_or(0, |p| p.entity_id);
        // Taken here, before the victim is swapped in, so the attacker's hands are found.
        let attack = self.attack_of(attacker_note.as_ref().map_or(attacker_id, |(id, _)| *id));
        let land = |g: &mut Self| {
            g.with_attack(attack.clone(), |g| {
                // Player.attack's oldLivingEntityHealth, for damageStatsAndHearts.
                let health = |g: &Self| g.player.as_ref().map_or(0.0, |p| p.health.health());
                let old_health = health(g);
                g.combat.player_attacker = Some((s.from, s.disable_blocking));
                if let Some((id, name)) = attacker_note.clone() {
                    g.note_player_attacker(&s.damage_type, id as u32, name, s.item.clone());
                }
                let hurt = g.mob_hits_player_from(s.amount, s.from, &s.damage_type, s.creative);
                g.combat.player_attacker = None;
                let (strength, xd, zd) = s.knockback;
                if hurt && strength > 0.0 {
                    if g.legacy_rules() {
                        g.legacy_extra_knockback(f64::from(strength), (xd, zd));
                    } else {
                        g.knock_back_player_full(
                            f64::from(strength),
                            xd,
                            zd,
                            PVP_SOURCE,
                            &attack,
                            s.amount,
                            true,
                        );
                    }
                }
                // Entity.igniteForSeconds on the victim: the fire timer only
                // rises, and a fire-immune victim (no player is by type) is spared.
                if hurt
                    && s.ignite > 0.0
                    && let Some(p) = g.player.as_mut()
                {
                    let _ = p.ignite_for_ticks((s.ignite * 20.0) as i32);
                }
                // The victim's thorns, dealt to the attacker below.
                let thorns = if hurt { g.thorns_damage() } else { Vec::new() };
                let dealt = hurt.then(|| {
                    let (feet, height) = g.player.as_ref().map_or(([0.0; 3], 1.8), |p| {
                        (
                            [p.position.x, p.position.y, p.position.z],
                            f64::from(p.dimensions.height),
                        )
                    });
                    Dealt {
                        id: victim_id,
                        actual: old_health - health(g),
                        feet,
                        height,
                    }
                });
                (dealt, thorns)
            })
        };
        let (dealt, thorns) = if harm {
            match victim {
                Victim::Guest(conn) => self.guest_struck_by(conn, land).unwrap_or_default(),
            }
        } else {
            Default::default()
        };
        let hurt = dealt.is_some();
        if hurt && (s.crit || s.magic) {
            let target = match victim {
                Victim::Guest(conn) => self
                    .lan
                    .as_ref()
                    .and_then(|host| host.hub.guest(conn))
                    .and_then(|g| g.motion.as_deref().map(|p| (g.entity_id, p))),
            };
            if let Some((id, p)) = target {
                let d = p.dimensions;
                let (feet, width, height) = (
                    [p.position.x, p.position.y, p.position.z],
                    f64::from(d.width),
                    f64::from(d.height),
                );
                if s.crit {
                    self.critical_hit(s.attacker, id, feet, width, height, false);
                }
                if s.magic {
                    self.critical_hit(s.attacker, id, feet, width, height, true);
                }
            }
        }
        self.pvp_aftermath(victim, s.attacker, thorns);
        let sound = match (hurt, s.crit, s.scale > 0.9) {
            (false, ..) => "minecraft:entity.player.attack.nodamage",
            (true, true, _) => "minecraft:entity.player.attack.crit",
            (true, false, true) => "minecraft:entity.player.attack.strong",
            (true, false, false) => "minecraft:entity.player.attack.weak",
        };
        let swept = s.sweep.filter(|_| hurt);
        if let Some(at) = swept {
            // The sweep around the player that was hit, as its attacker.
            let (area, id) = match victim {
                Victim::Guest(conn) => {
                    let g = self.lan.as_ref().and_then(|host| host.hub.guest(conn));
                    (g.map(guest_bounds), g.map_or(-1, |g| g.entity_id))
                }
            };
            let target = area.map(|area| (area, Spared::Player(id)));
            match s.attacker {
                None => {
                    // The host is checked out here: collect the sweep for the players.
                    self.combat.sweeps = Some(Vec::new());
                    self.sweep_attack(at, Some(s.from), target, s.scale);
                    for sweep in self.combat.sweeps.take().unwrap_or_default() {
                        self.sweep_players(&sweep);
                    }
                }
                Some(conn) => {
                    self.as_guest(conn, |g| g.sweep_attack(at, Some(s.from), target, s.scale));
                }
            }
        }
        // A critical hit a mod let sweep has both sounds (attackVisualEffects).
        if swept.is_none() || s.crit {
            self.audio.play(sound, Some(s.from), 1.0, 1.0);
        }
        dealt
    }

    /// What follows a player's blow on a player as the victim's hurt ends:
    /// the victim's thorns dealt back to the attacker (`ServerPlayer.die`'s
    /// `awardKillScore` waits for the death itself, in
    /// [`guest_award_kill_score`](Self::guest_award_kill_score)).
    pub(super) fn pvp_aftermath(
        &mut self,
        victim: Victim,
        attacker: Option<u32>,
        thorns: Vec<f32>,
    ) {
        let thorns_cause = self.player_attacker(victim.conn());
        for damage in thorns {
            match attacker {
                None => {
                    if let Some((id, name)) = &thorns_cause {
                        self.note_named_attacker("minecraft:thorns", *id, name.clone());
                    }
                    self.hurt_player_by("minecraft:thorns", damage);
                }
                Some(conn) => {
                    self.guest_hit_by(conn, |g| {
                        if let Some((id, name)) = &thorns_cause {
                            g.note_named_attacker("minecraft:thorns", *id, name.clone());
                        }
                        g.hurt_player_by("minecraft:thorns", damage)
                    });
                }
            }
        }
    }

    /// `ServerPlayer.die`'s `killer.awardKillScore(this, source)` for a guest,
    /// whatever source killed them (`LivingEntity.getKillCredit`), then
    /// `createWitherRose(killer)`: the killer's kill counts and `player_kills`,
    /// and the rose a wither's kill leaves where they fell. A mob credits no
    /// score.
    pub(super) fn guest_award_kill_score(&mut self, victim: u32, at: [f64; 3]) {
        let Some(id) = self
            .guest_combat
            .get(&victim)
            .and_then(|c| c.kill_credit(self.world.game_time))
        else {
            return;
        };
        let name = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(victim))
            .map(|g| g.name.clone());
        let in_place = self.lan_acting.is_none()
            && self
                .player
                .as_ref()
                .is_some_and(|p| p.entity_id as u32 == id);
        let guest = self.lan.as_ref().and_then(|host| {
            host.hub
                .guests
                .iter()
                // `awardKillScore`'s `victim != this`: a player's own blow that
                // killed them credits nothing.
                .find(|g| g.entity_id as u32 == id && g.conn != victim)
                .map(|g| g.conn)
        });
        if in_place {
            self.award_custom_stat("player_kills", 1);
            self.score_player_killed_named(name, true);
        } else if let Some(kconn) = guest {
            self.as_guest(kconn, |g| {
                g.award_custom_stat("player_kills", 1);
                g.score_player_killed_named(name, true);
            });
        }
        self.create_wither_rose_by(at, Some(id));
    }

    /// The sweep of the player in place, for the players it reaches: the
    /// damage (`1 + ratio * baseDamage`, plus the enchantments against a
    /// player, scaled by the attack strength) and who hits. The box is set
    /// by the caller.
    pub(super) fn player_sweep(&mut self, base: f32, scale: f32) -> Sweep {
        let from = self
            .player
            .as_ref()
            .map_or([0.0; 3], |p| [p.position.x, p.position.y, p.position.z]);
        let custom_damage = self
            .held()
            .filter(|_| {
                self.stations().enchantments.has_custom_damage_effects()
                    || self.stations().enchantments.has_native_post_attack()
            })
            .zip(self.player.as_ref())
            .map(|(held, player)| {
                let weapon = self.item_combat_stack(held);
                let motion = (player.fall_distance, player.fall_flying);
                let damage_type = self.stack_melee_damage_type(Some(&weapon), motion, true);
                SweepDamage {
                    weapon,
                    attacker: player.entity_id as u32,
                    base,
                    scale,
                    damage_type,
                    direct_motion: Some(motion),
                }
            });
        let damage = if custom_damage.is_some() {
            0.0
        } else {
            self.enchanted_damage("minecraft:player", base, None) * scale
        };
        Sweep {
            attacker: self.lan_acting,
            creative: self.creative,
            from,
            damage,
            custom_damage,
            knockback: self.extra_knockback_direction(),
            team: self.player_team().cloned(),
            hit_box: Aabb::new(Vec3::ZERO, Vec3::ZERO),
            skip: None,
            // One ignite serves every swept player; no single victim's
            // position names the sweep's ORIGIN.
            ignite: self.weapon_ignite_seconds(None),
        }
    }

    /// Secondary targets need the same veto as a direct hit. Deferred effects
    /// run after the swing, so lend the hook the attacker, never the victim.
    pub(super) fn secondary_attack_allowed(
        &mut self,
        attacker: Option<u32>,
        entity: i32,
        kind: &str,
        at: [f64; 3],
    ) -> bool {
        if !mod_api::__private::listened(mod_api::HookId::AttackEntity) {
            return true;
        }
        let check = |game: &mut Self| {
            let mut canceled = false;
            game.native_attack_entity(game.dim.id(), entity, kind, at, &mut canceled);
            !canceled
        };
        match attacker {
            Some(conn) => self.as_guest_here(conn, check).unwrap_or(false),
            None => check(self),
        }
    }

    /// A sweep from a mob hit reaches the other players. Inside a guest's
    /// turn the host holds the other players (`as_guest`), so it waits for
    /// the turn to end.
    pub(super) fn sweep_other_players(&mut self, sweep: Sweep) {
        if let Some(collect) = self.combat.sweeps.as_mut() {
            collect.push(sweep);
        } else if self.lan_acting.is_some() {
            self.creatures.sweeps.push(sweep);
        } else {
            self.sweep_players(&sweep);
        }
    }

    /// The sweeps guests' turns put off.
    pub(super) fn flush_sweeps(&mut self) {
        for sweep in std::mem::take(&mut self.creatures.sweeps) {
            self.sweep_other_players(sweep);
        }
    }

    /// `Player.doSweepAttack` on the players: each other player in the box,
    /// closer than 3 blocks (`distanceToSqr < 9`) and not an ally
    /// (`isAlliedTo`), is hurt (`ServerPlayer.canHarmPlayer`: the `pvp` rule)
    /// and pushed 0.4 along the attacker's yaw.
    pub(super) fn sweep_players(&mut self, sweep: &Sweep) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let from = Vec3::new(sweep.from[0], sweep.from[1], sweep.from[2]);
        let mut victims = Vec::new();
        for row in swept_guests(host, from, sweep.hit_box, sweep.attacker) {
            let g = &host.hub.guests[row];
            let team = self.score.board.players_team(&g.name).cloned();
            victims.push((Victim::Guest(g.conn), g.entity_id, team, g.position));
        }
        let (xd, zd) = sweep.knockback;
        let attacker = self.player_attacker(sweep.attacker);
        let attacker_id = self.player.as_ref().map_or(0, |p| p.entity_id);
        let attack = self.attack_of(attacker.as_ref().map_or(attacker_id, |(id, _)| *id as i32));
        let land = |g: &mut Self| {
            let damage = if let Some(damage) = &sweep.custom_damage {
                let victim = g.player.as_ref().map(|player| player.entity_id as u32);
                g.weapon_enchanted_damage(
                    &damage.weapon,
                    victim.map(|victim| (damage.attacker, victim)),
                    "minecraft:player",
                    &damage.damage_type,
                    damage.base,
                    damage.direct_motion,
                ) * damage.scale
            } else {
                sweep.damage
            };
            g.with_attack(attack.clone(), |g| {
                if let Some((id, name)) = &attacker {
                    g.note_named_attacker("minecraft:player_attack", *id, name.clone());
                }
                if g.mob_hits_player_from(
                    damage,
                    sweep.from,
                    "minecraft:player_attack",
                    sweep.creative,
                ) {
                    g.knock_back_player(0.4, xd, zd, PVP_SOURCE, &attack, damage);
                    if sweep.ignite > 0.0
                        && let Some(p) = g.player.as_mut()
                    {
                        let _ = p.ignite_for_ticks((sweep.ignite * 20.0) as i32);
                    }
                    // The swept player's thorns are dealt after the hit.
                    let feet = g
                        .player
                        .as_ref()
                        .map_or([0.0; 3], |p| [p.position.x, p.position.y, p.position.z]);
                    return (true, feet, g.thorns_damage());
                }
                (false, [0.0; 3], Vec::new())
            })
        };
        for (victim, id, team, at) in victims {
            if sweep.skip == Some(id)
                || horizon_client::scoreboard::teams_allied(team.as_ref(), sweep.team.as_ref())
                || !self
                    .ui
                    .rules
                    .bool_at(horizon_client::gamerules::vanilla::PVP)
            {
                continue;
            }
            if !self.secondary_attack_allowed(sweep.attacker, id, "minecraft:player", at) {
                continue;
            }
            let Victim::Guest(conn) = victim;
            let (hurt, feet, thorns) =
                self.guest_struck_by(conn, land)
                    .unwrap_or((false, [0.0; 3], Vec::new()));
            // doPostAttackEffects' victim side: its armour's thorns hurt the
            // attacker, as on a direct hit (pvp_land).
            let thorns_cause = self.player_attacker(victim.conn());
            for damage in thorns {
                match sweep.attacker {
                    None => {
                        if let Some((id, name)) = &thorns_cause {
                            self.note_named_attacker("minecraft:thorns", *id, name.clone());
                        }
                        self.hurt_player_by("minecraft:thorns", damage);
                    }
                    Some(conn) => {
                        self.guest_hit_by(conn, |g| {
                            if let Some((id, name)) = &thorns_cause {
                                g.note_named_attacker("minecraft:thorns", *id, name.clone());
                            }
                            g.hurt_player_by("minecraft:thorns", damage)
                        });
                    }
                }
            }
            if hurt {
                let tell = |g: &mut Self| {
                    if let Some(damage) = &sweep.custom_damage {
                        g.dispatch_weapon_post_attack(
                            &damage.weapon,
                            g.own_entity_id() as u32,
                            "minecraft:player",
                            id as u32,
                            "minecraft:player",
                            Some(feet),
                            "minecraft:player_attack",
                            None,
                        );
                    }
                };
                match sweep.attacker {
                    None => tell(self),
                    Some(conn) => {
                        let _ = self.as_guest(conn, tell);
                    }
                }
            }
        }
    }
}
