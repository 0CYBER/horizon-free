//! Maces (`MaceItem`): a hit after falling more than one and a half blocks is
//! a smash attack. It adds damage for the height fallen (more with Density),
//! stops the fall, cancels its damage and knocks the creatures around the
//! target away. The rest of a weapon hit (`Player.itemAttackInteraction`)
//! is here too: `hurtEnemy`, the post-attack enchantments and `postHurtEnemy`.
use super::Game;
use horizon_client::{
    enchant::EffectContext,
    health::ArmorWeapon,
    items::ItemStack,
    mobs::{Damage, Mob, MobEvent, Species, Who},
    particles::{ParticleOptions, ParticleType},
};
use horizon_core::{
    geometry::{Aabb, Vec3},
    position::BlockPos,
    random::RandomSource,
};

#[cfg(test)]
#[path = "tests/player_armor_weapon_tests.rs"]
mod player_armor_weapon_tests;

#[cfg(test)]
#[path = "tests/mace_player_smash_tests.rs"]
mod mace_player_smash_tests;

#[cfg(test)]
#[path = "tests/mace_dragon_smash_tests.rs"]
mod mace_dragon_smash_tests;

/// Swap the damage counters around one hurt. An earlier hit may still be awaiting
/// settlement, even on this same mob.
pub(super) fn swap_dealt_stats(mob: &mut Mob, (resisted, absorbed): (i32, i32)) -> (i32, i32) {
    (
        std::mem::replace(&mut mob.dealt_resisted, resisted),
        std::mem::replace(&mut mob.dealt_absorbed, absorbed),
    )
}

/// `MaceItem.SMASH_ATTACK_FALL_THRESHOLD`.
const FALL_THRESHOLD: f64 = 1.5;
/// `MaceItem.SMASH_ATTACK_HEAVY_THRESHOLD`.
const HEAVY_THRESHOLD: f64 = 5.0;
/// `MaceItem.SMASH_ATTACK_KNOCKBACK_RADIUS`.
const KNOCKBACK_RADIUS: f64 = 3.5;
/// `MaceItem.SMASH_ATTACK_KNOCKBACK_POWER`.
const KNOCKBACK_POWER: f32 = 0.7;

/// `Entity.considersEntityAsAlly` between the player (`player` its UUID)
/// and a mob, without the default's team form: `TamableAnimal`'s (a pet it
/// tamed) and `Allay`'s (an allay that likes it). The team form of
/// `Entity.isAlliedTo` is tested at the smash call site.
pub(super) fn ally_of_player(m: &Mob, player: Option<[i32; 4]>) -> bool {
    tamed_by(m, player) || m.species() == Species::Allay && m.extra.tame
}

/// A mob whose class is a `TamableAnimal`.
pub(super) fn is_tamable(m: &Mob) -> bool {
    matches!(
        m.species(),
        Species::Wolf
            | Species::Cat
            | Species::Parrot
            | Species::Nautilus
            | Species::ZombieNautilus
    )
}

/// A `TamableAnimal` that `isTame()` and `isOwnedBy` the player `owner` (its UUID).
fn tamed_by(m: &Mob, owner: Option<[i32; 4]>) -> bool {
    is_tamable(m) && m.extra.tame && m.extra.owner.is_some() && m.extra.owner == owner
}

/// The player a server player's blow landed on, as `MaceItem.hurtEnemy` reads it for a smash.
#[derive(Clone, Copy)]
pub(in crate::game) struct PlayerTarget {
    pub(in crate::game) entity_id: i32,
    pub(in crate::game) uuid: [i32; 4],
    pub(in crate::game) position: Vec3,
    pub(in crate::game) on_ground: bool,
}

/// The entity a sweep leaves out: the one the attack hit (`target` of
/// `Player.doSweepAttack`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Spared {
    Nothing,
    Mob(u32),
    Stand(u32),
    /// A player of the open world, by entity id.
    Player(i32),
}

/// `Player.doSweepAttack`'s `1 + ratio * f`, where `f` is the attack damage
/// after `baseDamageScaleFactor` (0.2 + strength^2 * 0.8).
fn sweep_base_damage(ratio: f32, attack_damage: f32, scale: f32) -> f32 {
    1.0 + ratio * attack_damage * (0.2 + scale * scale * 0.8)
}
/// `SmashPush::attacker` of a mob's smash: no guest has this connection.
const MOB_ATTACKER: u32 = u32::MAX;
/// A smash's knockback on the players, put off while a guest's turn holds
/// the other players.
pub(super) struct SmashPush {
    center: Vec3,
    heavy: f64,
    attacker: Option<u32>,
    /// The target, which `knockbackPredicate` spares: a player one by entity id.
    target: Spared,
    team: Option<horizon_client::scoreboard::Team>,
}
/// `MaceItem.getKnockbackPower` and the push of one entity at `at`, `heavy`
/// being 2 after a fall of more than five blocks.
fn smash_push(center: Vec3, heavy: f64, at: Vec3, velocity: &mut Vec3, resistance: f64) {
    let d = [at.x - center.x, at.y - center.y, at.z - center.z];
    let distance_sqr = d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
    if distance_sqr > KNOCKBACK_RADIUS.powi(2) {
        return;
    }
    let length = distance_sqr.sqrt();
    let power =
        (KNOCKBACK_RADIUS - length) * f64::from(KNOCKBACK_POWER) * heavy * (1.0 - resistance);
    if power <= 0.0 {
        return;
    }
    // Vec3.normalize: a vector shorter than 1e-5 has no direction.
    let (x, z) = if length < f64::from(1.0e-5f32) {
        (0.0, 0.0)
    } else {
        (d[0] / length * power, d[2] / length * power)
    };
    *velocity = Vec3::new(
        velocity.x + x,
        velocity.y + f64::from(KNOCKBACK_POWER),
        velocity.z + z,
    );
}

/// `MaceItem.canSmashAttack` with explicit actor state.
pub(in crate::game) fn can_smash(fall: f64, fall_flying: bool) -> bool {
    fall > FALL_THRESHOLD && !fall_flying
}

/// `MaceItem.getAttackDamageBonus`, with an explicit stack, actor fall and RNG.
pub(in crate::game) fn stack_smash_damage(
    enchantments: &horizon_items::enchant::Enchantments,
    stack: &horizon_items::items::ItemStack,
    fall: f64,
    ctx: &EffectContext<'_>,
    random: &mut horizon_core::random::LegacyRandom,
) -> f32 {
    let damage = if fall <= 3.0 {
        4.0 * fall
    } else if fall <= 8.0 {
        12.0 + 2.0 * (fall - 3.0)
    } else {
        22.0 + fall - 8.0
    };
    let per_block = enchantments.modify_value(
        Some(stack),
        "minecraft:smash_damage_per_fallen_block",
        ctx,
        random,
        0.0,
    );
    (damage + f64::from(per_block) * fall) as f32
}

impl Game<'_> {
    /// The weapon's source override, item override, then the actor's ordinary melee source.
    pub(in crate::game) fn stack_melee_damage_type(
        &self,
        stack: Option<&ItemStack>,
        (fall, flying): (f64, bool),
        player: bool,
    ) -> String {
        if let Some(value) =
            stack.and_then(|s| self.item_combat_component(s, "minecraft:damage_type"))
            && let Some(id) = value.as_str()
        {
            return horizon_core::identifier::Identifier::parse(id)
                .map_or_else(|_| id.to_owned(), |id| id.to_string());
        }
        if stack.is_some_and(|s| &*s.item == "minecraft:mace") && can_smash(fall, flying) {
            "minecraft:mace_smash".into()
        } else if player {
            "minecraft:player_attack".into()
        } else {
            "minecraft:mob_attack".into()
        }
    }
    fn holds_mace(&self) -> bool {
        self.inventory[self.selected]
            .as_ref()
            .is_some_and(|s| &*s.item == "minecraft:mace")
    }
    /// `MaceItem.canSmashAttack` for the player: falling and not gliding.
    fn can_smash_attack(&self) -> bool {
        self.player
            .as_ref()
            .is_some_and(|p| can_smash(p.fall_distance, p.fall_flying))
    }
    /// A held mace about to smash (`MaceItem.getItemDamageSource`: the attack
    /// is `mace_smash` damage).
    pub(super) fn smash_attack(&self) -> bool {
        self.holds_mace() && self.can_smash_attack()
    }
    /// The damage source of the player's hit from `from` with the held item.
    pub(super) fn attack_source(&self, from: [f64; 3]) -> Damage {
        let motion = self
            .player
            .as_ref()
            .map_or((0.0, false), |p| (p.fall_distance, p.fall_flying));
        let name = self.stack_melee_damage_type(self.held(), motion, true);
        let mut source = match name.as_str() {
            "minecraft:mace_smash" => Damage::mace(from),
            _ => Damage::player(from),
        };
        if name != "minecraft:mace_smash"
            && name != "minecraft:player_attack"
            && let Some(named) =
                horizon_client::mobs::NamedDamage::registered(&self.health_resources.damage, &name)
        {
            source.kind = horizon_client::mobs::DamageKind::Named(named);
        }
        source
    }

    /// `MaceItem.getAttackDamageBonus` against `victim`: 4 per block for the
    /// first three blocks fallen, 2 for the next five, 1 after that, plus
    /// `smash_damage_per_fallen_block` (Density) for every block.
    pub(super) fn smash_damage_bonus(&mut self, victim: &str, origin: Option<[f64; 3]>) -> f32 {
        if !self.smash_attack() {
            return 0.0;
        }
        let fall = self.player.as_ref().map_or(0.0, |p| p.fall_distance);
        let held = self.inventory[self.selected].clone();
        let Some(held) = held else { return 0.0 };
        let held = self.item_combat_stack(&held);
        let source = self.stack_melee_damage_type(
            Some(&held),
            self.player
                .as_ref()
                .map_or((0.0, false), |p| (p.fall_distance, p.fall_flying)),
            true,
        );
        let place = self.hit_place(origin);
        let ctx = EffectContext {
            place: Some(&place),
            this: Some(victim),
            attacker: Some("minecraft:player"),
            direct_attacker: Some("minecraft:player"),
            is_direct: true,
            damage_type: Some(&source),
            direct_motion: self
                .player
                .as_ref()
                .map(|p| (p.fall_distance, p.fall_flying)),
            items: Some(world_items!(self)),
            // `Enchantment.damageContext`: ORIGIN is the victim's position.
            origin,
            ..Default::default()
        };
        stack_smash_damage(
            &world_stations!(self).enchantments,
            &held,
            fall,
            &ctx,
            &mut self.world.random,
        )
    }
    /// `source.getEntity()` of a blow as `SulfurCube.knockback` reads it: its eye position
    /// (`getEyePosition`), view direction (`getLookAngle`, `calculateViewVector(xRot, yRot)`)
    /// and feet (`position`). The player is the one acting, a mob one in the list.
    pub(super) fn attacker_aim(
        &self,
        who: Option<horizon_client::mobs::Who>,
    ) -> Option<horizon_client::mobs::Aim> {
        match who? {
            horizon_client::mobs::Who::Player => {
                let p = self.player.as_ref()?;
                let look = horizon_world::view_direction::view_vector(self.pitch, self.yaw);
                Some(horizon_client::mobs::Aim {
                    eye: self.eye_position()?,
                    look: [look.x, look.y, look.z],
                    feet: [p.position.x, p.position.y, p.position.z],
                })
            }
            horizon_client::mobs::Who::Mob(id) => {
                let m = self.mobs.iter().find(|m| m.id == id)?;
                Some(horizon_client::mobs::Aim {
                    eye: [m.position.x, m.eye_y(), m.position.z],
                    look: m.look_angle(),
                    feet: [m.position.x, m.position.y, m.position.z],
                })
            }
        }
    }
    /// Only the connected owner's acting context supplies a verified identity.
    /// Guests and unresolved sources retain the existing damage API behavior.
    pub(super) fn owner_damage_uuid(&self) -> Option<[i32; 4]> {
        if self.lan_acting.is_some() && self.lan_acting_uuid.is_none() {
            return None;
        }
        let actual = self
            .lan_acting_uuid
            .map(horizon_client::lan::playerdata::uuid_ints)
            .or(self.level.player_uuid)?;
        let owner = self
            .serving
            .as_ref()
            .map(|s| horizon_client::lan::playerdata::uuid_ints(s.owner))
            .or(self.level.player_uuid)?;
        (actual == owner).then_some(actual)
    }
    /// Verified UUID of whichever player currently occupies `self.player`:
    /// an acting LAN guest's UUID when `lan_acting` is set, otherwise the
    /// owner's verified UUID.
    pub(super) fn acting_damage_uuid(&self) -> Option<[i32; 4]> {
        if self.lan_acting.is_some() {
            self.lan_acting_uuid
                .map(horizon_client::lan::playerdata::uuid_ints)
        } else {
            self.owner_damage_uuid()
        }
    }
    /// `DamageSource.getWeaponItem` for a hit on the player, when its
    /// `armor_effectiveness` enchantments (Breach) can thin the armour: the
    /// stack the mob that swung holds, and the registry its effects are read
    /// from. A projectile's weapon (an arrow's `firedFromWeapon`) is not
    /// passed: no vanilla bow carries the component.
    pub(super) fn player_armor_weapon(
        &self,
        attacker: Option<u32>,
        projectile: bool,
    ) -> Option<ArmorWeapon> {
        if projectile {
            return None;
        }
        let mob = self.mobs.iter().find(|m| Some(m.id) == attacker)?;
        let stack = mob.extra.main_hand_stack()?;
        let enchantments = world_stations!(self).enchantments.clone();
        if !enchantments.has_component(stack, "minecraft:armor_effectiveness") {
            return None;
        }
        Some(ArmorWeapon {
            place: Box::new(self.player_enchantment_place()),
            stack: stack.clone(),
            enchantments,
            attacker: mob.kind.id.clone(),
            // `DamageSource.isDirect`: the mob swung itself.
            is_direct: true,
        })
    }
    /// `LivingEntity.hurtServer` of the mob at `index` by the player's hit:
    /// the weapon's `armor_effectiveness` enchantments (Breach) thin its armor.
    pub(super) fn hurt_by_player(&mut self, index: usize, amount: f32, source: Damage) -> bool {
        let attack = self.attack_of_who(Some(horizon_client::mobs::Who::Player));
        let held = self.held().cloned();
        let aim = self.attacker_aim(source.attacker);
        let kind = self.mobs[index].kind.id.clone();
        let pos = self.mobs[index].position;
        let place = self.hit_place(Some([pos.x, pos.y, pos.z]));
        let ctx = EffectContext {
            this: Some(&kind),
            attacker: Some("minecraft:player"),
            direct_attacker: Some("minecraft:player"),
            is_direct: true,
            damage_type: Some(match source.kind {
                horizon_client::mobs::DamageKind::MaceSmash => "minecraft:mace_smash",
                horizon_client::mobs::DamageKind::Spear => "minecraft:spear",
                horizon_client::mobs::DamageKind::Thorns => "minecraft:thorns",
                _ => "minecraft:player_attack",
            }),
            items: Some(world_items!(self)),
            // `Enchantment.damageContext`: ORIGIN is the victim's position.
            origin: place.origin,
            place: Some(&place),
            ..Default::default()
        };
        let enchantments = &world_stations!(self).enchantments;
        // CombatRules.getDamageAfterAbsorb: EnchantmentHelper.modifyArmorEffectiveness.
        let mut breach = |fraction: f32, random: &mut horizon_core::random::LegacyRandom| {
            enchantments.modify_value(
                held.as_ref(),
                "minecraft:armor_effectiveness",
                &ctx,
                random,
                fraction,
            )
        };
        let old_health = self.mobs[index].health;
        // The causing entity's aim, for what turns a blow by where it points
        // (`SulfurCube.knockback`).
        self.mobs[index].creative_attacker = self.creative;
        self.mobs[index].attacker_aim = aim;
        let pending = swap_dealt_stats(&mut self.mobs[index], (0, 0));
        let id = self.mobs[index].id;
        let hurt = self.mobs[index].damage_with(
            crate::game::entity::damage_level_of!(self, &attack),
            amount,
            source,
            Some(&mut breach),
        );
        // Captured now: the outbox handed back below can hurt this mob again.
        let tail_ran = self.mobs[index].hurt_tail_ran;
        let health_changed = self.mobs[index].health != old_health;
        let (resisted, absorbed) = swap_dealt_stats(&mut self.mobs[index], pending);
        self.mobs[index].attacker_aim = None;
        self.mobs[index].creative_attacker = false;
        self.settle_creaking_hurt(id);
        // `Guardian.hurtServer`'s spikes answer the attacker inside the hurt,
        // before `super.hurtServer` returns: those hits land here, where
        // `Who::Player` is the player whose blow this is. Left in the outbox,
        // the end-of-tick sweep would deal them with no player in place (a
        // serving thread's players are all guests).
        let raised = std::mem::take(&mut self.mobs[index].outbox);
        let (hits, rest): (Vec<_>, Vec<_>) = raised.into_iter().partition(|e| {
            matches!(
                e,
                MobEvent::DamagePlayer { .. } | MobEvent::DamageMob { .. }
            )
        });
        self.mobs[index].outbox = rest;
        let _ = self.handle_mob_events(hits);
        // LivingEntity.getDamageAfterMagicAbsorb and actuallyHurt:
        // Stats.DAMAGE_DEALT_RESISTED and DAMAGE_DEALT_ABSORBED for the attacking player,
        // awarded here, during that player's own attack (a server's guest has its own
        // statistics only inside `as_guest`).
        self.award_dealt_stats(resisted, absorbed);
        if hurt && health_changed {
            self.mob_damage_event(id);
        }
        if hurt && tail_ran {
            // `LivingEntity.hurtServer`: PLAYER_HURT_ENTITY whenever the
            // causing entity is a ServerPlayer, here at the tail of the one
            // entry every player-caused mob hurt comes through (melee, mace
            // smash and sweep, spear, thorns), so none of them can miss it
            // and none can fire it twice. A hit the mob shrugged off before
            // the tail (a sulfur cube with a block, `damage_with` still true)
            // never reached it and must not fire: the tail ran or it did
            // not, whatever the health did.
            let victim = self.mob_entity(&self.mobs[index]);
            let kind = horizon_client::health::damage_type(source.kind, true);
            self.player_hit(&victim, kind, None, amount);
        }
        hurt
    }
    /// Awards the player in place the tenths a hit's victims resisted and absorbed (the mobs'
    /// `dealt_resisted` and `dealt_absorbed`), as `damage_dealt_resisted` and
    /// `damage_dealt_absorbed`.
    pub(super) fn award_dealt_stats(&mut self, resisted: i32, absorbed: i32) {
        if resisted > 0 {
            self.award_custom_stat("damage_dealt_resisted", resisted);
        }
        if absorbed > 0 {
            self.award_custom_stat("damage_dealt_absorbed", absorbed);
        }
    }
    /// A guest's statistics are only in place during that guest's turn. A host shot
    /// is settled on the host's own instance, never on a guest it hits.
    pub(super) fn award_shot_stats(&mut self, guest: Option<u32>, (r, a): (i32, i32)) {
        if (r, a) == (0, 0) {
            return;
        }
        if guest == self.lan_acting {
            self.award_dealt_stats(r, a);
        } else if let Some(conn) = guest {
            self.as_guest(conn, |g| g.award_dealt_stats(r, a));
        }
    }

    /// Takes the resisted and absorbed tenths a projectile's hit left on the mobs; the
    /// player in place gets them when `by_player` (see [`Game::award_dealt_stats`]).
    pub(super) fn settle_dealt_stats(&mut self, by_player: bool) {
        let (resisted, absorbed) = self.mobs.iter_mut().fold((0, 0), |(r, a), m| {
            (
                i32::saturating_add(r, std::mem::take(&mut m.dealt_resisted)),
                i32::saturating_add(a, std::mem::take(&mut m.dealt_absorbed)),
            )
        });
        if by_player {
            self.award_dealt_stats(resisted, absorbed);
        }
    }
    /// [`Game::settle_dealt_stats`] for the player who shot or threw a projectile, `guest`
    /// (none: this game's own player): a LAN guest's own statistics are only reachable
    /// inside `as_guest`, so neither the host nor the guest acting now is credited, and
    /// nobody is once the shooter has left.
    pub(super) fn settle_dealt_stats_of(&mut self, guest: Option<u32>) {
        match guest {
            // The host threw it: credited here only when the host itself is
            // acting; inside a guest's turn the host's own instance settles
            // its copy, and crediting the acting guest would name the victim.
            None if self.lan_acting.is_some() => self.settle_dealt_stats(false),
            None => self.settle_dealt_stats(true),
            Some(conn) if self.lan_acting == Some(conn) => self.settle_dealt_stats(true),
            Some(conn) => {
                if self
                    .as_guest(conn, |g| g.settle_dealt_stats(true))
                    .is_none()
                {
                    self.settle_dealt_stats(false);
                }
            }
        }
    }
    /// `Player.itemAttackInteraction` after the player's hit landed on the mob
    /// at `index`: the item's `hurtEnemy` (the "used" statistic of a weapon),
    /// the post-attack enchantments, then `postHurtEnemy` with the weapon's
    /// wear.
    pub(super) fn weapon_hit(
        &mut self,
        index: usize,
        weapon: Option<&ItemStack>,
        damage_type: &str,
    ) {
        let Some(stack) = weapon.cloned().or_else(|| self.held().cloned()) else {
            // An empty hand still meets the victim's own post-attack
            // enchantments (Thorns).
            self.post_attack(index, None, damage_type);
            return;
        };
        let items = self.res.items();
        let weapon = items
            .weapon_damage(&stack)
            .map(|damage| (damage, items.get(&stack.item).map_or(0, |i| i.max_damage)));
        self.native_hurt_enemy_event(&stack, index);
        let smash = self.smash_attack();
        if smash {
            self.mace_hurt_enemy(index);
        }
        if weapon.is_some() {
            self.award_stat("used", &stack.item, 1);
        }
        self.post_attack(index, Some(&stack), damage_type);
        // MaceItem.postHurtEnemy
        if smash && let Some(p) = self.player.as_mut() {
            p.fall_distance = 0.0;
        }
        self.weapon_wear(&stack);
    }
    /// `ItemStack.postHurtEnemy`: `hurtAndBreak(weapon.itemDamagePerAttack)` of
    /// the weapon in the acting hand.
    pub(super) fn weapon_wear(&mut self, stack: &ItemStack) {
        let items = self.res.items();
        // `ItemStack.getMaxDamage`: the stack's own `minecraft:max_damage`
        // component when it carries one, else the prototype's.
        let weapon = items
            .weapon_damage(stack)
            .map(|damage| (damage, items.stack_max_damage(stack)));
        if let Some((per_attack, max)) = weapon
            && max > 0
            && !self.creative
        {
            self.damage_held(per_attack);
        }
    }
    /// `MaceItem.hurtEnemy` for a smash: the fall stops and its damage is
    /// waived from where the hit landed, the ground or air smash sounds, and
    /// the knockback around the target.
    fn mace_hurt_enemy(&mut self, index: usize) {
        let target_on_ground = self.mobs[index].on_ground;
        if let Some(fall) = self.mace_smash_self(target_on_ground) {
            let target = &self.mobs[index];
            self.smash_knockback(target.position, Spared::Mob(target.id), None, fall);
        }
    }
    /// `MaceItem.hurtEnemy` for a mob's smash (`Mob.doHurtTarget`'s
    /// `if (wasHurt)`, target living): the ground or air smash sounds at
    /// the attacker's feet, and the knockback around the target spares the
    /// attacker, the target, whatever is allied to the attacker and a
    /// tamable owned by the target (a player: no mob owns one). The fall stop and waiver themselves ran
    /// in the tick at blow time (see `do_hurt_target`), before this tick's
    /// travel; a blow that did not land takes the waiver back there.
    /// `fall` is the fall distance the blow was struck at. A mob is no
    /// `ServerPlayer`:
    /// no motion packet and no spawn-extra-particles flag follow it, and
    /// `Mob.doHurtTarget` never calls `postHurtEnemy`, so the fall distance
    /// itself is not reset here.
    pub(in crate::game) fn mob_mace_hurt_enemy(&mut self, attacker: u32, target: Who, fall: f64) {
        let (target_pos, target_on_ground, spared, target_owner) = match target {
            Who::Mob(id) => {
                let Some(m) = self.mobs.iter().find(|m| m.id == id) else {
                    return;
                };
                (m.position, m.on_ground, Spared::Mob(id), None)
            }
            Who::Player => {
                let Some(p) = self.player.as_ref() else {
                    return;
                };
                (
                    p.position,
                    p.ground.on_ground,
                    Spared::Player(p.entity_id),
                    Some(self.acting_uuid()),
                )
            }
        };
        let Some(m) = self.mobs.iter().find(|m| m.id == attacker) else {
            return;
        };
        if m.extra.main_hand_id() != Some("minecraft:mace") || !can_smash(fall, m.extra.fall_flying)
        {
            return;
        }
        let feet = [m.position.x, m.position.y, m.position.z];
        let silent = m.silent;
        let team = self.mob_team(attacker).cloned();
        let sound = if target_on_ground {
            if fall > HEAVY_THRESHOLD {
                "minecraft:item.mace.smash_ground_heavy"
            } else {
                "minecraft:item.mace.smash_ground"
            }
        } else {
            "minecraft:item.mace.smash_air"
        };
        if !silent {
            self.audio.play(sound, Some(feet), 1.0, 1.0);
        }
        // `MaceItem.knockback`: the dust pillar under the target, then every
        // living entity within 3.5 blocks of it but the attacker and the
        // target pushed away and up, harder after a fall of more than five.
        let on_pos = [
            target_pos.x.floor() as i32,
            (target_pos.y - f64::from(1.0e-5f32)).floor() as i32,
            target_pos.z.floor() as i32,
        ];
        self.level_event_at(2013, on_pos, 750);
        let heavy = if fall > HEAVY_THRESHOLD { 2.0 } else { 1.0 };
        // `knockbackPredicate`: spared are the attacker and the target, what
        // is allied to the attacker, and a tamable owned by the target.
        let allied: Vec<u32> = self
            .mobs
            .iter()
            .filter(|m| {
                tamed_by(m, target_owner)
                    || horizon_client::scoreboard::teams_allied(team.as_ref(), self.mob_team(m.id))
            })
            .map(|m| m.id)
            .collect();
        for m in self.mobs.iter_mut().filter(|m| {
            m.id != attacker
                && target != Who::Mob(m.id)
                && m.alive()
                && !m.removed
                && !allied.contains(&m.id)
        }) {
            let resistance = m.knockback_resistance();
            smash_push(target_pos, heavy, m.position, &mut m.velocity, resistance);
        }
        for s in self.armor_stands.iter_mut().filter(|s| !s.marker) {
            smash_push(target_pos, heavy, s.position, &mut s.velocity, 0.0);
        }
        // The players are pushed like a guest's smash pushes them, the host
        // and every guest being bystanders.
        let push = SmashPush {
            center: target_pos,
            heavy,
            attacker: Some(MOB_ATTACKER),
            target: spared,
            team,
        };
        if self.lan_acting.is_some() {
            self.creatures.smash_pushes.push(push);
        } else {
            self.smash_push_players(&push);
        }
    }
    /// The attacker's side of `MaceItem.hurtEnemy` for a smash: the fall
    /// stops, its damage is waived from where the hit landed, and the ground
    /// or air smash sound plays. The fall distance it was, if there is a
    /// player.
    fn mace_smash_self(&mut self, target_on_ground: bool) -> Option<f64> {
        let p = self.player.as_mut()?;
        p.velocity = Vec3::new(p.velocity.x, f64::from(0.01f32), p.velocity.z);
        // A server player's client is told (ClientboundSetEntityMotionPacket): it moves by
        // itself, so without it a Wind Burst's push would add to the speed of the fall.
        p.health.sync_velocity = true;
        // calculateImpactPosition: an earlier impact below the player stays.
        let impact = match p.impulse.impact_position {
            Some(at) if at.y <= p.position.y => at,
            _ => p.position,
        };
        p.impulse.set_ignore_fall_damage(true, Some(impact));
        let fall = p.fall_distance;
        let feet = [p.position.x, p.position.y, p.position.z];
        let sound = if target_on_ground {
            p.spawn_extra_particles_on_fall = true;
            if fall > HEAVY_THRESHOLD {
                "minecraft:item.mace.smash_ground_heavy"
            } else {
                "minecraft:item.mace.smash_ground"
            }
        } else {
            "minecraft:item.mace.smash_air"
        };
        self.audio.play(sound, Some(feet), 1.0, 1.0);
        Some(fall)
    }
    /// What a server's guest does after their hit hurt another player
    /// (`Player.attack`'s `wasHurt` block): `setLastHurtMob`, the weapon's
    /// side, `damageStatsAndHearts`, the exhaustion and the sprint a
    /// knockback stops.
    /// Returns the attacker's motion when a smash set it, which
    /// `MaceItem.hurtEnemy` sends at once (`ClientboundSetEntityMotionPacket`),
    /// not at the end of the tick after gravity (#8246). The mark from before
    /// the hit stays.
    pub(in crate::game) fn pvp_hit_after(
        &mut self,
        dealt: &super::lan_pvp::Dealt,
        victim: Option<PlayerTarget>,
        strike: &super::lan_pvp::Strike,
    ) -> Option<Vec3> {
        let p = self.player.as_mut()?;
        let marked = std::mem::take(&mut p.health.sync_velocity);
        self.set_player_hurt_target(Some(dealt.id as u32));
        if let Some(weapon) = &strike.weapon {
            self.dispatch_weapon_post_attack(
                weapon,
                self.own_entity_id() as u32,
                "minecraft:player",
                dealt.id as u32,
                "minecraft:player",
                Some(dealt.feet),
                &strike.damage_type,
                None,
            );
        }
        self.weapon_hit_player(victim);
        let p = self.player.as_mut()?;
        let sent = std::mem::replace(&mut p.health.sync_velocity, marked).then_some(p.velocity);
        self.damage_stats_and_hearts(dealt.actual, dealt.feet, dealt.height);
        self.pvp_exhaustion();
        if strike.stops_sprint() {
            self.stop_sprint_after_extra_knockback();
        }
        sent
    }
    /// `Player.itemAttackInteraction` after the player's hit hurt another
    /// player: the weapon's side of it, as `weapon_hit` does for a mob. A
    /// smash stops the fall, knocks the creatures and players around the
    /// victim away (`MaceItem.knockback`), and its Wind Burst (a
    /// `post_attack` explosion on the attacker) launches the attacker.
    pub(super) fn weapon_hit_player(&mut self, victim: Option<PlayerTarget>) {
        let Some(stack) = self.held().cloned() else {
            return;
        };
        let smash = self.smash_attack();
        let victim_origin = victim.map(|v| [v.position.x, v.position.y, v.position.z]);
        let on_ground = victim.is_some_and(|v| v.on_ground);
        if smash
            && let Some(fall) = self.mace_smash_self(on_ground)
            && let Some(victim) = victim
        {
            self.smash_knockback(
                victim.position,
                Spared::Player(victim.entity_id),
                Some(victim.uuid),
                fall,
            );
        }
        if self.res.items().weapon_damage(&stack).is_some() {
            self.award_stat("used", &stack.item, 1);
        }
        self.post_attack_bursts(
            &stack,
            "minecraft:player",
            victim_origin,
            Some("minecraft:player"),
            "minecraft:player",
        );
        // MaceItem.postHurtEnemy
        if smash && let Some(p) = self.player.as_mut() {
            p.fall_distance = 0.0;
        }
        self.weapon_wear(&stack);
    }
    /// `Player.itemAttackInteraction` after the player's hit hurt the armor
    /// stand `id` (a living target) at `center`: as `weapon_hit` does for a
    /// mob, a smash stops the fall and knocks the creatures around the stand
    /// away, and the Wind Burst (a `post_attack` explosion on the attacker)
    /// launches the attacker.
    pub(super) fn weapon_hit_stand(&mut self, id: u32, center: Vec3, on_ground: bool) {
        self.weapon_hit_special(
            "minecraft:armor_stand",
            Spared::Stand(id),
            center,
            on_ground,
        );
    }
    /// `Player.itemAttackInteraction` after the player's hit hurt a part of the
    /// dragon `id`: `hurtEnemy` and `postHurtEnemy` take the part's
    /// `parentMob`, so the weapon hits the dragon at its own position.
    pub(super) fn weapon_hit_dragon(&mut self, id: u32) {
        const KIND: &str = "minecraft:ender_dragon";
        let Some(center) = self.dragon.get(id).map(|d| d.position) else {
            return;
        };
        if let Some(stack) = self.held().cloned() {
            self.native_hurt_enemy(&stack, id, KIND);
        }
        // `EnderDragon` has no physics, so it is never on the ground. The
        // knockback walks the mobs, which do not hold the dragon: nothing to spare.
        self.weapon_hit_special(KIND, Spared::Nothing, center, false);
    }
    /// The held weapon's `hurtEnemy`, post-attack effects and `postHurtEnemy`
    /// against a living target of type `kind` that is not one of the mobs.
    fn weapon_hit_special(&mut self, kind: &str, target: Spared, center: Vec3, on_ground: bool) {
        let Some(stack) = self.held().cloned() else {
            return;
        };
        if self.smash_attack()
            && let Some(fall) = self.mace_smash_self(on_ground)
        {
            self.smash_knockback(center, target, None, fall);
        }
        if self.res.items().weapon_damage(&stack).is_some() {
            self.award_stat("used", &stack.item, 1);
        }
        self.post_attack_bursts(
            &stack,
            kind,
            Some([center.x, center.y, center.z]),
            Some("minecraft:player"),
            "minecraft:player",
        );
        // MaceItem.postHurtEnemy
        if self.smash_attack()
            && let Some(p) = self.player.as_mut()
        {
            p.fall_distance = 0.0;
        }
        self.weapon_wear(&stack);
    }
    /// `MaceItem.knockback`: the dust pillar (level event 2013) under the
    /// target, then every living entity within 3.5 blocks of it but the
    /// player and the target pushed away and up, harder after a fall of more
    /// than five blocks. Spectators, the player's allies (`isAlliedTo`: its
    /// pets, the allays that like it and the mobs on its scoreboard team),
    /// marker armor stands and creative flyers are spared, and so are the
    /// tamed animals the target owns (`animal.isOwnedBy(entity)`): only a
    /// player target, by `target_uuid`, can own one.
    fn smash_knockback(
        &mut self,
        center: Vec3,
        target: Spared,
        target_uuid: Option<[i32; 4]>,
        fall: f64,
    ) {
        // Entity.getOnPos without a supporting block.
        let on_pos = [
            center.x.floor() as i32,
            (center.y - f64::from(1.0e-5f32)).floor() as i32,
            center.z.floor() as i32,
        ];
        self.level_event_at(2013, on_pos, 750);
        let heavy = if fall > HEAVY_THRESHOLD { 2.0 } else { 1.0 };
        let player = Some(self.acting_uuid());
        // `knockbackPredicate`'s team form of `Entity.isAlliedTo`: the mobs
        // whose `getTeam` (their own, else their tame owner's) is allied to
        // the attacker's. Collected before the loop, which borrows the mobs
        // mutably; a teamless attacker allies with no mob.
        let team = self.player_team().cloned();
        let team_allies: Vec<u32> = if team.is_some() {
            self.mobs
                .iter()
                .filter(|m| {
                    horizon_client::scoreboard::teams_allied(team.as_ref(), self.mob_team_of(m))
                })
                .map(|m| m.id)
                .collect()
        } else {
            Vec::new()
        };
        for m in self.mobs.iter_mut().filter(|m| {
            target != Spared::Mob(m.id)
                && m.alive()
                && !m.removed
                && !ally_of_player(m, player)
                && !team_allies.contains(&m.id)
                && !(target_uuid.is_some() && tamed_by(m, target_uuid))
        }) {
            let resistance = m.knockback_resistance();
            smash_push(center, heavy, m.position, &mut m.velocity, resistance);
        }
        for s in self
            .armor_stands
            .iter_mut()
            .filter(|s| !s.marker && target != Spared::Stand(s.id))
        {
            smash_push(center, heavy, s.position, &mut s.velocity, 0.0);
        }
        // The host and the LAN guests are living entities too. A guest's turn
        // holds the other players (`as_guest`): the push waits for it to end.
        let push = SmashPush {
            center,
            heavy,
            attacker: self.lan_acting,
            target,
            team,
        };
        if self.lan_acting.is_some() {
            self.creatures.smash_pushes.push(push);
        } else {
            self.smash_push_players(&push);
        }
    }
    /// `MaceItem.knockback` on the players but the attacker and the target:
    /// the host unless it attacked, and every guest but the attacker.
    /// `AttackEntity` hears of a player's attack only, never of a mob's.
    fn smash_push_players(&mut self, push: &SmashPush) {
        let by_mob = push.attacker == Some(MOB_ATTACKER);
        // Timed as a span of its own, so a capture names it.
        let _span = horizon_client::spans::guard("smash_push");
        if let Some(conn) = push.attacker
            && let Some(p) = self.player.as_ref()
            && push.target != Spared::Player(p.entity_id)
            && !self.spectator()
            && p.position.distance_squared(push.center) < KNOCKBACK_RADIUS.powi(2)
            && (by_mob || self.secondary_hit_on_host_allowed(conn))
        {
            self.smash_push_player(push);
        }
        // `smash_push` moves a player only within `KNOCKBACK_RADIUS` of the centre, by the position of its feet,
        // which is inside its box, so a player whose box does not meet the cube of that radius around the centre
        // is not pushed. 2 more on every side covers any difference between a guest row's box and its body's (a
        // move this tick), as the splash potion's reach does.
        let reach = KNOCKBACK_RADIUS + 2.0;
        let area = Aabb::new(push.center, push.center).inflate(Vec3::new(reach, reach, reach));
        if by_mob || !mod_api::__private::listened(mod_api::HookId::AttackEntity) {
            self.each_guest_hit_meeting_except(area, push.attacker, |g| g.smash_push_player(push));
            return;
        }
        for conn in self.guests_meeting_except(area, push.attacker) {
            let Some(target) = self.lan.as_ref().and_then(|host| host.hub.guest(conn)) else {
                continue;
            };
            let [x, y, z] = target.position;
            if push.target == Spared::Player(target.entity_id)
                || target.spectator()
                || Vec3::new(x, y, z).distance_squared(push.center) >= KNOCKBACK_RADIUS.powi(2)
                || !self.secondary_attack_allowed(
                    push.attacker,
                    target.entity_id,
                    "minecraft:player",
                    target.position,
                )
            {
                continue;
            }
            self.guest_hit_by(conn, |g| g.smash_push_player(push));
        }
    }
    /// [`Self::smash_push_players`] with every guest taking its turn: the reference the area's loop is compared with.
    #[cfg(test)]
    fn smash_push_players_full(&mut self, push: &SmashPush) {
        if push.attacker.is_some() {
            self.smash_push_player(push);
        }
        self.each_guest_hit_except(push.attacker, |g| g.smash_push_player(push));
    }
    /// The pushes guests' smashes put off.
    pub(super) fn flush_smash_pushes(&mut self) {
        for push in std::mem::take(&mut self.creatures.smash_pushes) {
            self.smash_push_players(&push);
        }
    }
    /// `MaceItem.knockback` on the player here (the host, or the guest swapped
    /// in): not the target, a spectator, an ally of the attacker (`isAlliedTo`:
    /// the same team) or a creative player flying.
    fn smash_push_player(&mut self, push: &SmashPush) {
        if let (Some(host), Some(attacker), Some(target)) =
            (&self.lan, push.attacker, self.lan_acting)
            && let (Some(from), Some(to)) = (host.hub.guest(attacker), host.hub.guest(target))
            && !host.hub.guests_can_melee(from, to)
        {
            return;
        }
        let id = self.player.as_ref().map(|p| p.entity_id);
        if id.is_some_and(|id| push.target == Spared::Player(id))
            || self.spectator()
            || horizon_client::scoreboard::teams_allied(push.team.as_ref(), self.player_team())
        {
            return;
        }
        let creative = self.creative;
        let Some(p) = self.player.as_mut() else {
            return;
        };
        if creative && p.flying {
            return;
        }
        let resistance = p.attribute("minecraft:knockback_resistance").unwrap_or(0.0);
        smash_push(
            push.center,
            push.heavy,
            p.position,
            &mut p.velocity,
            resistance,
        );
    }
    /// `Player.doSweepAttack`'s victims: every other living mob and every
    /// armor stand (but a marker one) in `target`'s box inflated by
    /// (1, 0.25, 1) and under three blocks from the player takes
    /// `getEnchantedDamage(1 + sweeping ratio * attack damage) * strength`,
    /// knocked back 0.4 along the player's yaw. The player's allies and the
    /// target (`spared`) are spared.
    pub(super) fn sweep_damage(&mut self, target: Aabb, spared: Spared, scale: f32) {
        let Some(player) = self.player.as_ref() else {
            return;
        };
        let attack = self.attack_of(player.entity_id);
        let from = [player.position.x, player.position.y, player.position.z];
        let weapon = self.held().cloned();
        let area = target.inflate(Vec3::new(1.0, 0.25, 1.0));
        let near = |at: Vec3| {
            (0..3)
                .map(|a| [at.x, at.y, at.z][a] - from[a])
                .map(|d| d * d)
                .sum::<f64>()
                < 9.0
        };
        // The enchantment's `sweeping_damage_ratio` attribute modifier (level /
        // (level + 1)) on the attribute's 0 to 1 range.
        let ratio = self
            .res
            .stations()
            .enchantments
            .attribute_add(
                self.inventory[self.selected].as_ref(),
                "minecraft:sweeping_damage_ratio",
            )
            .clamp(0.0, 1.0) as f32;
        // `f` of doSweepAttack: the attack damage attribute after
        // baseDamageScaleFactor (a sweep is never a smash or a critical hit).
        let spin = self.player.as_ref().map_or(0.0, |p| p.auto_spin_attack_dmg);
        let attribute = if spin > 0.0 {
            spin
        } else {
            self.attack_damage()
        };
        let base = sweep_base_damage(ratio, attribute, scale);
        let (xd, zd) = self.extra_knockback_direction();
        let uuid = Some(self.acting_uuid());
        let allies = self.player_allies();
        // getEntitiesOfClass walks the entity sections (x, then z, then y)
        // under the box, each in the order its entities were added.
        let section = |at: Vec3| {
            (
                (at.x.floor() as i32) >> 4,
                (at.z.floor() as i32) >> 4,
                (at.y.floor() as i32) >> 4,
            )
        };
        let mut victims: Vec<((i32, i32, i32), u32, bool)> = Vec::new();
        for m in &self.mobs {
            if spared != Spared::Mob(m.id)
                && m.alive()
                && !m.removed
                && !allies.contains(&m.id)
                && !ally_of_player(m, uuid)
                && m.bounds().intersects(area)
                && near(m.position)
            {
                victims.push((section(m.position), m.id, false));
            }
        }
        for s in &self.armor_stands {
            if !s.marker
                && spared != Spared::Stand(s.id)
                && s.bounds().intersects(area)
                && near(s.position)
            {
                victims.push((section(s.position), s.id, true));
            }
        }
        victims.sort_by_key(|&(key, id, _)| (key, id));
        for (_, id, is_stand) in victims {
            if is_stand {
                let Some(i) = self.armor_stands.iter().position(|s| s.id == id) else {
                    continue;
                };
                let at = self.armor_stands[i].position;
                if !self.secondary_attack_allowed(
                    self.lan_acting,
                    id as i32,
                    "minecraft:armor_stand",
                    [at.x, at.y, at.z],
                ) {
                    continue;
                }
                // knockback(0.4F, ..) follows a hurtServer that landed, on a
                // stand that is still there (LivingEntity.knockback).
                if !self.punch_armor_stand(i) {
                    continue;
                }
                let mut knock = horizon_client::health::Knock {
                    strength: f64::from(0.4_f32),
                    x: xd,
                    z: zd,
                };
                let source = mod_api::entity::health::HurtSource {
                    damage_type: "minecraft:player_attack",
                    causing: attack.attacker,
                    direct: attack.attacker,
                    position: None,
                };
                let level = crate::game::entity::damage_level_of!(self, &attack);
                let pushed = horizon_client::health::Hurting::ArmorStand(id as i32, source);
                // The smash pushes the armor stand through the short entry, as it pushes the mobs
                // below (`knockback(power, x, z)`).
                let canceled = level
                    .through_short_knockback(|level| level.knockback_canceled(pushed, &mut knock));
                if canceled || knock.strength <= 0.0 {
                    continue;
                }
                let (mut kx, mut kz) = (knock.x, knock.z);
                while kx * kx + kz * kz < f64::from(1.0e-5_f32) {
                    let r = &mut self.world.random;
                    kx = (r.next_double() - r.next_double()) * 0.01;
                    kz = (r.next_double() - r.next_double()) * 0.01;
                }
                let len = (kx * kx + kz * kz).sqrt();
                if let Some(s) = self.armor_stands.iter_mut().find(|s| s.id == id) {
                    s.velocity = Vec3::new(
                        s.velocity.x / 2.0 - kx / len * knock.strength,
                        if s.on_ground {
                            (s.velocity.y / 2.0 + knock.strength).min(0.4)
                        } else {
                            s.velocity.y
                        },
                        s.velocity.z / 2.0 - kz / len * knock.strength,
                    );
                }
                continue;
            }
            let Some(i) = self.mobs.iter().position(|m| m.id == id) else {
                continue;
            };
            let kind = self.mobs[i].kind.id.clone();
            let kind = format!("minecraft:{}", kind.trim_start_matches("minecraft:"));
            let at = self.mobs[i].position;
            if !self.secondary_attack_allowed(self.lan_acting, id as i32, &kind, [at.x, at.y, at.z])
            {
                continue;
            }
            let amount = self.enchanted_damage(&kind, base, Some(id)) * scale;
            let source = self.attack_source(from);
            // hurtServer first; the knockback and post-attack effects follow
            // only when it landed.
            let old_health = self.mobs[i].health;
            if self.hurt_by_player(i, amount, source) {
                if old_health > 0.0 && !self.mobs[i].alive() {
                    self.native_kill_event(i);
                }
                let level = crate::game::entity::damage_level_of!(self, &attack);
                self.mobs[i].knockback(level, 0.4, xd, zd, &source, amount);
                self.remember_mob_player_credit(self.mobs[i].id);
                self.post_attack(
                    i,
                    weapon.as_ref(),
                    super::creatures::damage_type(source.kind, true),
                );
            }
        }
        // `getEntitiesOfClass(LivingEntity.class)` takes the other players too.
        let mut sweep = self.player_sweep(base, scale);
        sweep.hit_box = area;
        sweep.skip = match spared {
            Spared::Player(id) => Some(id),
            _ => None,
        };
        self.sweep_other_players(sweep);
    }
    /// Level event 2013 (`ParticleUtils.spawnSmashAttackParticles`): dust
    /// pillars of the block at `pos`, a cluster over it and a ring 3.5 out.
    pub(super) fn smash_dust(&mut self, pos: BlockPos, count: i32) {
        let state = self.world.block(pos.x, pos.y, pos.z);
        let Some((sprite, tint)) = self.particle_sprite(state, [pos.x, pos.y, pos.z]) else {
            return;
        };
        let options = ParticleOptions::block(ParticleType::DustPillar, sprite, tint);
        let center = [
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 1.0,
            f64::from(pos.z) + 0.5,
        ];
        let near = f64::from(0.2f32);
        let mut i = 0;
        while (i as f32) < count as f32 / 3.0 {
            let r = self.particles.random();
            let x = center[0] + r.next_gaussian() / 2.0;
            let z = center[2] + r.next_gaussian() / 2.0;
            let v = [
                r.next_gaussian() * near,
                r.next_gaussian() * near,
                r.next_gaussian() * near,
            ];
            self.particles.add(&options, [x, center[1], z], v);
            i += 1;
        }
        let far = f64::from(0.05f32);
        let mut i = 0;
        while (i as f32) < count as f32 / 1.5 {
            let r = self.particles.random();
            let angle = f64::from(i);
            let x = center[0] + KNOCKBACK_RADIUS * angle.cos() + r.next_gaussian() / 2.0;
            let z = center[2] + KNOCKBACK_RADIUS * angle.sin() + r.next_gaussian() / 2.0;
            let v = [
                r.next_gaussian() * far,
                r.next_gaussian() * far,
                r.next_gaussian() * far,
            ];
            self.particles.add(&options, [x, center[1], z], v);
            i += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "daily"]
    fn guest_smash_pushes_unallied_host_with_pvp_off() {
        crate::game::native_guest_turn_tests::with_guests(|game| {
            assert!(
                game.ui
                    .rules
                    .set("pvp", horizon_client::gamerules::Value::Bool(false))
            );
            let feet = Vec3::new(3.0, 64.0, 5.0);
            let mut host = horizon_client::motion::PlayerMotion::new(game.motion, feet).unwrap();
            host.entity_id = 99;
            game.player = Some(host);
            game.smash_push_players(&SmashPush {
                center: Vec3::new(2.0, 64.0, 5.0),
                heavy: 1.0,
                attacker: Some(12),
                target: Spared::Nothing,
                team: None,
            });
            assert!(game.player.as_ref().unwrap().velocity.x > 0.0);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn vanished_guest_cannot_push_a_bystander_with_a_smash() {
        crate::game::native_guest_turn_tests::with_guests(|game| {
            let push = SmashPush {
                center: Vec3::new(2.0, 64.0, 5.0),
                heavy: 1.0,
                attacker: Some(12),
                target: Spared::Nothing,
                team: None,
            };
            for hidden in [true, false] {
                game.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .set_hidden(12, hidden.then_some(3));
                game.as_guest(13, |g| {
                    let before = g.player.as_ref().unwrap().velocity;
                    g.smash_push_player(&push);
                    assert_eq!(g.player.as_ref().unwrap().velocity == before, hidden);
                })
                .unwrap();
            }
        });
    }

    #[test]
    #[ignore = "daily"]
    fn secondary_attack_checks_the_bystander_as_the_attacker() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct Protect(Arc<AtomicUsize>);
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Protect {
            fn attack_entity(
                &self,
                host: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::AttackEntityEvent<'_>,
            ) -> mod_api::Flow {
                assert_eq!(host.players().acting_player().unwrap().uuid(), 12);
                if event.entity == 99 {
                    assert_eq!(event.pos, [4.0, 64.0, 5.0]);
                    return mod_api::Flow::Cancel;
                }
                assert_eq!(event.entity, 13);
                assert_eq!(event.kind, "minecraft:player");
                assert_eq!(event.pos[0], 3.0);
                if self.0.fetch_add(1, Ordering::Relaxed) < 4 {
                    mod_api::Flow::Cancel
                } else {
                    mod_api::Flow::Continue
                }
            }
        }
        let calls = Arc::new(AtomicUsize::new(0));
        let mods = vec![mod_api::ModEntry::new(
            "protect",
            Box::new(Protect(calls.clone())),
        )];
        mod_platform::testing::with_mods(mods.into(), || {
            crate::game::native_guest_turn_tests::with_guests(|game| {
                for conn in [12, 13] {
                    game.lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .update_guest(conn, |g| {
                            g.loaded = true;
                            g.load_timeout = 0;
                        })
                        .unwrap();
                    game.as_guest(conn, |g| {
                        use horizon_client::command::args::GameMode;
                        g.set_game_mode(GameMode::Creative);
                        g.set_game_mode(GameMode::Survival);
                    })
                    .unwrap();
                }
                let state = |g: &mut Game<'_>| {
                    let p = g.player.as_ref().unwrap();
                    (p.health.health(), p.velocity)
                };
                let before = game.as_guest(13, state).unwrap();
                let center = Vec3::new(2.0, 64.0, 5.0);
                let area = Aabb::new(center, Vec3::new(3.0, 65.0, 5.0));
                game.as_guest(12, |g| g.sweep_damage(area, Spared::Nothing, 1.0))
                    .unwrap();
                game.flush_sweeps();
                assert_eq!(calls.load(Ordering::Relaxed), 1);
                game.smash_push_players(&SmashPush {
                    center,
                    heavy: 1.0,
                    attacker: Some(12),
                    target: Spared::Nothing,
                    team: None,
                });
                assert_eq!(calls.load(Ordering::Relaxed), 2);
                game.stab_players = game.stab_players_for(12);
                game.as_guest(12, |g| {
                    assert!(
                        g.queue_player_stab(
                            0,
                            8.0,
                            true,
                            true,
                            true,
                            horizon_client::first_person::Hand::Main
                        )
                        .is_none()
                    );
                })
                .unwrap();
                assert_eq!(calls.load(Ordering::Relaxed), 3);
                assert!(game.player_projectile_allowed(Some(13), 13));
                assert!(!game.player_projectile_allowed(Some(12), 13));
                assert_eq!(calls.load(Ordering::Relaxed), 4);
                assert_eq!(game.as_guest(13, state).unwrap(), before);
                // The same swing must still reach a bystander when protection is lifted.
                game.as_guest(12, |g| g.sweep_damage(area, Spared::Nothing, 1.0))
                    .unwrap();
                game.flush_sweeps();
                assert!(game.as_guest(13, state).unwrap().0 < before.0);

                // A local host is a body in play, not a row in the guest index.
                let mut body = horizon_client::motion::PlayerMotion::new(
                    game.motion,
                    Vec3::new(4.0, 64.0, 5.0),
                )
                .unwrap();
                body.entity_id = 99;
                game.player = Some(body);
                game.level.player_uuid = Some([0, 0, 0, 99]);
                let before = state(game);
                game.smash_push_players(&SmashPush {
                    center,
                    heavy: 1.0,
                    attacker: Some(12),
                    target: Spared::Player(13),
                    team: None,
                });
                assert_eq!(state(game), before);
                assert!(!game.secondary_hit_on_host_allowed(12));
            });
        });
    }

    #[test]
    fn sweep_damage_is_one_without_the_enchantment() {
        // A fully charged diamond sword (8 attack damage): neighbours take 1.
        assert_eq!(sweep_base_damage(0.0, 8.0, 1.0), 1.0);
        // Sweeping Edge III adds the ratio of the (charged) attack damage.
        assert_eq!(sweep_base_damage(0.75, 8.0, 1.0), 7.0);
        // baseDamageScaleFactor at 0.95 strength.
        let scaled = sweep_base_damage(0.5, 8.0, 0.95);
        assert!((scaled - (1.0 + 0.5 * 8.0 * (0.2 + 0.95 * 0.95 * 0.8))).abs() < 1e-6);
    }

    /// A hit takes the mace one point (`Weapon.itemDamagePerAttack`): a part of the mace that
    /// multiplies the wear by 5 makes it 5, one that halves it leaves 0 (the item stays whole), one
    /// that cancels it none; an iron sword without a part wears as vanilla.
    #[test]
    #[ignore = "daily"]
    fn a_damage_item_part_changes_the_wear_of_a_weapon_hit() {
        use crate::game::damage_item_tests::{Rule, with_wear_part};
        with_wear_part("minecraft:mace", Rule::Times(5), |game, wear| {
            let hit = |game: &mut Game<'_>, item: &str| {
                game.creative = false;
                game.selected = 0;
                let weapon = ItemStack::new(item, 1);
                game.inventory[0] = Some(weapon.clone());
                game.weapon_wear(&weapon);
                game.inventory[0].as_ref().unwrap().damage
            };
            assert_eq!(hit(game, "minecraft:mace"), 5);
            assert_eq!(wear.take_asked(), [1]);
            wear.set(Rule::Halve);
            assert_eq!(hit(game, "minecraft:mace"), 0);
            assert_eq!(wear.take_asked(), [1]);
            wear.set(Rule::Cancel);
            assert_eq!(hit(game, "minecraft:mace"), 0);
            assert_eq!(wear.take_asked(), [1]);
            assert_eq!(hit(game, "minecraft:iron_sword"), 1);
            assert!(wear.take_asked().is_empty());
        });
    }
}
