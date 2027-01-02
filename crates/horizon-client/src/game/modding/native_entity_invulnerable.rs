//! An entity's invulnerability for native server mods, through an
//! `EntityRef` (docs/modding/src/how-to/native-mods.md, "Entity and level handles"): the
//! `Invulnerable` flag (`Entity.permanentlyInvulnerable`) and
//! `LivingEntity.damageCooldownTime`, the ticks after a hit in which a
//! weaker one does only the difference. Horizon has no counterpart yet of
//! 26.3's own `Entity.invulnerableTime` timer, so neither is offered. Reads
//! return None and writes false for a stale handle, on a client, and for a
//! kind Horizon keeps no such state for.
use super::{Game, commands::Target};
use horizon_client::mobs::Damage;
use mod_api::EntityRef;

/// [`Game::saved_invulnerability`] over a saved-data map alone, for a caller
/// that already borrows the map (and nothing else of the game) immutably.
pub(in crate::game) fn saved_invulnerability_in(
    raw: &std::collections::HashMap<u32, horizon_core::nbt::Tag>,
    id: u32,
) -> (bool, i32) {
    use horizon_core::nbt::{JavaString, Tag};
    use std::sync::LazyLock;
    // The two keys, built once: a `JavaString` is UTF-16 in a `Vec`, and building one per
    // lookup allocated twice for every armor stand, item and dragon, every tick.
    static FLAG: LazyLock<JavaString> = LazyLock::new(|| "Invulnerable".into());
    static WINDOW: LazyLock<JavaString> = LazyLock::new(|| "invulnerable_time".into());
    match raw.get(&id) {
        Some(Tag::Compound(map)) => (
            map.get(&*FLAG)
                .and_then(horizon_client::nbt_path::byte_value)
                .is_some_and(|value| value != 0),
            match map.get(&*WINDOW) {
                Some(Tag::Int(ticks)) => *ticks,
                _ => 0,
            },
        ),
        _ => (false, 0),
    }
}

/// [`Game::saved_refuses_damage`] over the saved-data map and the damage
/// registry alone.
pub(in crate::game) fn saved_refuses_damage_in(
    raw: &std::collections::HashMap<u32, horizon_core::nbt::Tag>,
    registry: &horizon_world::damage_source::Catalog,
    id: u32,
    damage_type: &str,
    creative_source: bool,
) -> bool {
    let (flag, window) = saved_invulnerability_in(raw, id);
    if !flag && window <= 0 {
        return false;
    }
    let bypass = registry
        .id(damage_type)
        .is_some_and(|kind| registry.in_tag(kind, "minecraft:bypasses_invulnerability"));
    !(bypass || creative_source)
}

impl Game<'_> {
    /// Whether a named causing entity is a creative player.
    pub(in crate::game) fn creative_damage_source_id(&self, id: i32) -> bool {
        id != 0
            && ((id == self.own_entity_id() && self.creative)
                || self.lan.as_ref().is_some_and(|host| {
                    host.hub
                        .guests
                        .iter()
                        .any(|g| g.entity_id == id && g.creative())
                }))
    }
    /// Ask listeners about a nonliving entity damage source.
    pub(in crate::game) fn native_nonliving_invulnerable(
        &mut self,
        id: u32,
        kind: &str,
        source: horizon_client::health::HurtSource<'_>,
        vanilla: bool,
    ) -> bool {
        crate::game::entity::damage_level_of!(self, scoped).invulnerability_check(
            horizon_client::health::Hurting::Entity(id as i32, kind, source),
            vanilla,
        )
    }
    /// A player's body, where it is kept now.
    pub(super) fn native_player_body(
        &self,
        t: Target,
    ) -> Option<&horizon_client::motion::PlayerMotion> {
        match t {
            Target::Player => self.player.as_ref(),
            Target::Guest(conn) => self.lan.as_ref()?.hub.guest(conn)?.motion.as_deref(),
            _ => None,
        }
    }
    pub(super) fn native_player_body_mut(
        &mut self,
        t: Target,
    ) -> Option<&mut horizon_client::motion::PlayerMotion> {
        match t {
            Target::Player => self.player.as_mut(),
            Target::Guest(conn) => self.lan.as_mut()?.hub.guests.motion_mut(conn),
            _ => None,
        }
    }

    /// `Entity.isPermanentlyInvulnerable`: the `Invulnerable` flag, which
    /// only damage that bypasses invulnerability (the void, `/kill`) or a
    /// creative player gets past. Answers for every entity kind on a server.
    pub(super) fn entity_permanently_invulnerable(&self, entity: EntityRef) -> Option<bool> {
        let target = self.native_entity_target(entity)?;
        Some(self.read_entity_base(target)?.state.invulnerable)
    }
    /// `Entity.setInvulnerable`: the write side of
    /// [`entity_permanently_invulnerable`](Self::entity_permanently_invulnerable).
    /// False where the entity is gone or is a dragon part.
    pub(super) fn entity_set_invulnerable(
        &mut self,
        entity: EntityRef,
        invulnerable: bool,
    ) -> bool {
        let Some(target) = self.native_entity_target(entity) else {
            return false;
        };
        self.update_entity_base(target, |state| state.invulnerable = invulnerable)
    }

    /// `Entity.invulnerableTime` (arismoko/horizon#916): the entity-level invulnerability
    /// window, its own field on a mob and a player — never the living damage
    /// cooldown — and the saved `invulnerable_time` tag for the other kinds on
    /// a server. Counted down by the base tick; `isTemporarilyInvulnerable` is
    /// it above zero. On a client, reads the local player or a tracked mob;
    /// None for a stale, untracked, or unsupported handle.
    pub(super) fn entity_invulnerable_time(&self, entity: EntityRef) -> Option<i32> {
        match self.native_entity_read_target(entity)? {
            Target::Mob(id) => Some(self.mobs.iter().find(|m| m.id == id)?.invulnerable_time),
            t @ (Target::Player | Target::Guest(_)) => {
                Some(self.native_player_body(t)?.health.invulnerable_time)
            }
            t if self.is_logical_server() => self.saved_invulnerable_time(t),
            _ => None,
        }
    }
    /// `Entity.setInvulnerableTime` (arismoko/horizon#916): the write side of
    /// [`native_entity_invulnerable_time`](Self::native_entity_invulnerable_time).
    /// False where the entity is gone or keeps no such field.
    pub(super) fn entity_set_invulnerable_time(&mut self, entity: EntityRef, ticks: i32) -> bool {
        let ticks = ticks.max(0);
        match self.native_entity_target(entity) {
            Some(Target::Mob(id)) => match self.mobs.iter_mut().find(|m| m.id == id) {
                Some(m) => {
                    m.invulnerable_time = ticks;
                    true
                }
                None => false,
            },
            Some(t @ (Target::Player | Target::Guest(_))) => {
                self.native_player_body_mut(t).is_some_and(|p| {
                    p.health.invulnerable_time = ticks;
                    true
                })
            }
            Some(t) => self.set_saved_invulnerable_time(t, ticks),
            None => false,
        }
    }

    /// `LivingEntity.hurtTime` (#19578): ticks left of the red hurt flash,
    /// its own field on a mob, a player, the ender dragon and an armor
    /// stand, and counted down by each one's base tick on both sides. On a
    /// client, reads the local player or a tracked entity Horizon
    /// simulates; None for a stale, untracked, or unsupported handle.
    pub(super) fn entity_hurt_time(&self, entity: EntityRef) -> Option<i32> {
        match self.native_entity_read_target(entity)? {
            Target::Mob(id) => Some(self.mobs.iter().find(|m| m.id == id)?.hurt_time),
            t @ (Target::Player | Target::Guest(_)) => {
                Some(self.native_player_body(t)?.health.hurt.hurt_time)
            }
            Target::Dragon(id) => Some(self.dragon.get(id)?.hurt_time),
            Target::Stand(id) => Some(self.armor_stands.iter().find(|s| s.id == id)?.hurt_time),
            _ => None,
        }
    }
    /// `LivingEntity.setHurtTime` (#19578): the write side of
    /// `entity_hurt_time`. A negative count is 0, as the countdown only
    /// runs above 0. False where the entity is gone or keeps no such
    /// timer, and on a client.
    pub(super) fn entity_set_hurt_time(&mut self, entity: EntityRef, ticks: i32) -> bool {
        let ticks = ticks.max(0);
        match self.native_entity_target(entity) {
            Some(Target::Mob(id)) => match self.mobs.iter_mut().find(|m| m.id == id) {
                Some(m) => {
                    m.hurt_time = ticks;
                    true
                }
                None => false,
            },
            Some(t @ (Target::Player | Target::Guest(_))) => {
                self.native_player_body_mut(t).is_some_and(|p| {
                    p.health.hurt.hurt_time = ticks;
                    true
                })
            }
            Some(Target::Dragon(id)) => self.dragon.get_mut(id).is_some_and(|d| {
                d.hurt_time = ticks;
                true
            }),
            Some(Target::Stand(id)) => match self.armor_stands.iter_mut().find(|s| s.id == id) {
                Some(s) => {
                    s.hurt_time = ticks;
                    true
                }
                None => false,
            },
            _ => false,
        }
    }

    /// A non-mob kind's saved invulnerability (arismoko/horizon#916), the one parse of its
    /// entity data: the `Invulnerable` flag and the `invulnerable_time`
    /// window. `(false, 0)` where its data has neither.
    pub(in crate::game) fn saved_invulnerability(&self, id: u32) -> (bool, i32) {
        saved_invulnerability_in(&self.persist.raw, id)
    }
    /// The saved `invulnerable_time` tag of a non-mob entity's data (arismoko/horizon#916):
    /// 0 where its entity data has none. None for a kind that keeps none.
    fn saved_invulnerable_time(&self, t: Target) -> Option<i32> {
        let id = match t {
            Target::Stand(id) | Target::Dragon(id) | Target::Item(id) => id,
            _ => return None,
        };
        Some(self.saved_invulnerability(id).1)
    }
    /// `Entity.isInvulnerableToBase` over a non-mob kind's saved flag and
    /// window (arismoko/horizon#916) — the one place that refusal is decided: past only for
    /// `#bypasses_invulnerability` damage and a creative player's hit
    /// (`isCreativePlayer`). False where the saved state has neither.
    pub(in crate::game) fn saved_refuses_damage(
        &self,
        id: u32,
        damage_type: &str,
        creative_source: bool,
    ) -> bool {
        saved_refuses_damage_in(
            &self.persist.raw,
            &self.health_resources.damage,
            id,
            damage_type,
            creative_source,
        )
    }
    /// `DamageSource.isCreativePlayer` (arismoko/horizon#916): the causing player's creative
    /// mode, the host's own or a guest's; false for anything else. The one
    /// decision every invulnerability gate shares with `/damage`'s and the
    /// dragon's.
    pub(in crate::game) fn creative_source_of(&self, cause: Option<Target>) -> bool {
        match cause {
            Some(Target::Player) => self.creative,
            Some(Target::Guest(conn)) => self.command_guest(conn).is_some_and(|g| g.creative()),
            _ => false,
        }
    }
    /// Writes the `invulnerable_time` tag into a non-mob entity's saved data
    /// (arismoko/horizon#916).
    fn set_saved_invulnerable_time(&mut self, t: Target, ticks: i32) -> bool {
        use horizon_core::nbt::Tag;
        let id = match t {
            Target::Stand(id) | Target::Dragon(id) | Target::Item(id) => id,
            _ => return false,
        };
        let mut compound = match self.persist.raw.get(&id) {
            Some(Tag::Compound(map)) => map.clone(),
            _ => std::collections::BTreeMap::new(),
        };
        compound.insert("invulnerable_time".into(), Tag::Int(ticks.max(0)));
        self.persist.raw.insert(id, Tag::Compound(compound));
        true
    }
    /// `Entity.baseTick`'s countdown of a non-mob kind's saved
    /// `invulnerable_time` (arismoko/horizon#916): one less each tick while it runs, so the
    /// window an entity carries in its saved data closes like a mob's and a
    /// player's do.
    pub(in crate::game) fn tick_saved_invulnerable_time(&mut self, id: u32) {
        use horizon_core::nbt::Tag;
        let ticks = self.saved_invulnerability(id).1;
        if ticks <= 0 {
            return;
        }
        let ticks = ticks - 1;
        let mut compound = match self.persist.raw.get(&id) {
            Some(Tag::Compound(map)) => map.clone(),
            _ => std::collections::BTreeMap::new(),
        };
        compound.insert("invulnerable_time".into(), Tag::Int(ticks));
        self.persist.raw.insert(id, Tag::Compound(compound));
    }

    /// `Entity.hurtServer` of `amount` from a source of `damage_type`
    /// (`minecraft:generic`'s shape), `direct` the entity that dealt it (a
    /// shot arrow) and `causing` the one responsible for it (its shooter):
    /// the engine's own hurt paths take it — the damage type, the attacker,
    /// armor, the cooldown and every hurt hook kept, the damage event the
    /// hit already broadcasts — by kind: the player's and mobs' for the
    /// living, the item, dragon and crystal branches for the damageable
    /// rest. True when the damage was taken. None for a stale handle, false
    /// for a kind that cannot be hurt or an unregistered damage type. Stale
    /// direct/causing handles are treated as absent sources.
    pub(super) fn entity_hurt(
        &mut self,
        entity: EntityRef,
        damage_type: &str,
        amount: f32,
        direct: Option<EntityRef>,
        causing: Option<EntityRef>,
    ) -> Option<bool> {
        let target = self.native_entity_target(entity)?;
        let direct = direct.and_then(|e| self.native_entity_target(e));
        let causing = causing.and_then(|e| self.native_entity_target(e));
        // `DamageSource(type, cause, at)`: the source position the knockback
        // pushes away from is the direct entity's.
        let from = direct.and_then(|t| self.target_position(t));
        Some(self.hurt_target(target, amount, damage_type, direct, causing, from))
    }

    /// `Entity.isInvulnerableTo` for a source of `damage_type`: arismoko/horizon#842's own
    /// decision, the guard every mob damage hook runs after — dead or
    /// removed, fire immunity, or the `Invulnerable` flag nothing but
    /// `#bypasses_invulnerability` gets past. None for a stale handle or a
    /// kind with no such decision (the player's paths answer their refusals
    /// at hurt time).
    pub(super) fn entity_invulnerable_to_damage(
        &self,
        entity: EntityRef,
        damage_type: &str,
    ) -> Option<bool> {
        let Target::Mob(id) = self.native_entity_target(entity)? else {
            return None;
        };
        let m = self.mobs.iter().find(|m| m.id == id)?;
        Some(self.mob_query_invulnerable(m, damage_type))
    }

    /// `Entity.isInvulnerableTo` asked of `mob` outside a hit, for a source of `damage_type`:
    /// the vanilla answer, which `entity_invulnerability_check` listeners may change.
    pub(in crate::game) fn mob_query_invulnerable(
        &self,
        mob: &horizon_client::mobs::Mob,
        damage_type: &str,
    ) -> bool {
        let source = Damage::of(Self::damage_kind(
            &self.health_resources.damage,
            damage_type,
        ));
        // LivingEntity.isInvulnerableTo's EnchantmentHelper.isImmuneToDamage. A query only
        // reads the level, so a requirement's draw comes from a copy of its random.
        let vanilla = mob.refuses_damage(&source, Some(world_items!(self)))
            || mob.immune_by_enchantment(
                world_items!(self),
                &source,
                &horizon_client::health::NO_ATTACK,
                &mut self.world.random.clone(),
            );
        horizon_client::health::query_invulnerability(
            &self.world,
            &self.pack.assets.registry,
            Some(world_items!(self)),
            Some(&self.pack.block_registries),
            &self.damage_hooks,
            horizon_client::health::Hurting::Mob(mob, &source),
            vanilla,
        )
    }

    /// `isInvulnerableToBase` of a non-living entity the acting player strikes in melee
    /// (`player_attack`), asked of listeners.
    pub(in crate::game) fn native_player_hit_invulnerable(&mut self, id: u32, kind: &str) -> bool {
        let attacker = self.own_entity_id();
        let source = horizon_client::health::HurtSource {
            damage_type: "minecraft:player_attack",
            causing: attacker,
            direct: attacker,
            position: None,
        };
        let vanilla = self.saved_refuses_damage(id, "minecraft:player_attack", self.creative);
        self.native_nonliving_invulnerable(id, kind, source, vanilla)
    }

    /// Whether `source`'s damage may hit `entity` through their teams
    /// (`Player.canHarmPlayer`, `Team.allowFriendlyFire`,
    /// `DamageSource.doTeamsAllowDamage`): allies without friendly fire
    /// cannot. Entities without a team always can. None for a stale handle.
    pub(super) fn entity_entities_team_damage_allowed(
        &self,
        entity: EntityRef,
        source: EntityRef,
    ) -> Option<bool> {
        let own = self.native_target_team(self.native_entity_target(entity)?)?;
        let their = self.native_target_team(self.native_entity_target(source)?)?;
        Some(horizon_client::scoreboard::teams_allow_damage(own, their))
    }

    /// The team an entity is on: a mob's own or its tamed owner's, the
    /// acting player's, a guest's by name.
    pub(super) fn native_target_team(
        &self,
        t: Target,
    ) -> Option<Option<&horizon_client_core::scoreboard::Team>> {
        Some(match t {
            Target::Player => self.player_team(),
            Target::Guest(conn) => self
                .score
                .board
                .players_team(&self.command_guest(conn)?.name),
            Target::Mob(id) => self.mob_team(id),
            _ => None,
        })
    }

    /// `Entity.isInvulnerableToPiercingWeapon` (`isInvulnerable`): the
    /// `Entity.isInvulnerable()`: the `Invulnerable` flag or the window
    /// `Entity.invulnerableTime` keeps open — a mob's own fields, a player's
    /// health, the saved tags for the other kinds (arismoko/horizon#916). None for a stale
    /// handle.
    pub(super) fn entity_invulnerable_to_piercing_weapon(&self, entity: EntityRef) -> Option<bool> {
        match self.native_entity_target(entity)? {
            Target::Mob(id) => Some(self.mobs.iter().find(|m| m.id == id)?.is_invulnerable()),
            t @ (Target::Player | Target::Guest(_)) => {
                let p = self.native_player_body(t)?;
                Some(p.health.permanently_invulnerable || p.health.invulnerable_time > 0)
            }
            t => {
                let id = match t {
                    Target::Stand(id) | Target::Dragon(id) | Target::Item(id) => id,
                    _ => return None,
                };
                let (flag, window) = self.saved_invulnerability(id);
                Some(flag || window > 0)
            }
        }
    }

    /// `LivingEntity.damageCooldownTime`: 20 after a hit, counting down;
    /// while it is above 10 a hit does only what it deals beyond the last
    /// one. Mobs and players; on a client, reads the local player or a tracked
    /// mob.
    pub(super) fn entity_damage_cooldown_time(&self, entity: EntityRef) -> Option<i32> {
        match self.native_entity_read_target(entity)? {
            Target::Mob(id) => Some(self.mobs.iter().find(|m| m.id == id)?.invulnerable),
            t => Some(self.native_player_body(t)?.health.hurt.cooldown),
        }
    }
    /// Sets `LivingEntity.damageCooldownTime`, as mods do to let rapid hits
    /// through (0). Mobs and players.
    pub(super) fn entity_set_damage_cooldown_time(
        &mut self,
        entity: EntityRef,
        ticks: i32,
    ) -> bool {
        let Some(t) = self.native_entity_target(entity) else {
            return false;
        };
        match t {
            Target::Mob(id) => match self.mobs.iter_mut().find(|m| m.id == id) {
                Some(m) => {
                    m.invulnerable = ticks;
                    true
                }
                None => false,
            },
            t => match self.native_player_body_mut(t) {
                Some(p) => {
                    p.health.hurt.cooldown = ticks;
                    true
                }
                None => false,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::native_entity_refs::tests::with_game;
    use horizon_client::mobs::Mob;
    use horizon_core::geometry::Vec3;
    use mod_api::{EntityRef, WorldEpoch};

    #[test]
    #[ignore = "daily"]
    fn review_unknown_damage_type_is_refused() {
        with_game(|game| {
            let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            game.mobs.push(Mob::new(300001, pig, Vec3::ZERO, 0.0));
            let victim = game.entity(300001).unwrap();
            assert_eq!(
                victim.hurt(game, "missing:unknown", 5.0, None, None),
                Some(false)
            );
            assert_eq!(game.mobs[0].health, 10.0);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn review_fire_immune_query() {
        with_game(|game| {
            let blaze = game.res.mob_types().get("minecraft:blaze").unwrap().clone();
            game.mobs.push(Mob::new(300001, blaze, Vec3::ZERO, 0.0));
            let victim = game.entity(300001).unwrap();
            assert_eq!(
                victim.invulnerable_to_damage(game, "minecraft:in_fire"),
                Some(true)
            );
        });
    }

    struct SourceProbe(std::sync::Arc<std::sync::Mutex<Vec<(i32, i32)>>>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for SourceProbe {
        fn living_incoming_damage(
            &self,
            _: &mut dyn mod_api::LevelRandomHost,
            event: &mut mod_api::LivingIncomingDamageEvent<'_>,
        ) -> mod_api::Flow {
            self.0
                .lock()
                .unwrap()
                .push((event.source.direct, event.source.causing));
            mod_api::Flow::Continue
        }
    }

    #[test]
    #[ignore = "daily"]
    fn review_direct_entity_preserved() {
        let heard = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "probe",
            Box::new(SourceProbe(heard.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                for id in 300001..=300003 {
                    game.mobs.push(Mob::new(id, pig.clone(), Vec3::ZERO, 0.0));
                }
                let victim = game.entity(300001).unwrap();
                let direct = game.entity(300002).unwrap();
                let causing = game.entity(300003).unwrap();
                for damage_type in [
                    "minecraft:arrow",
                    "minecraft:mob_attack",
                    "minecraft:generic",
                ] {
                    assert!(game.entity_set_damage_cooldown_time(victim, 0));
                    assert_eq!(
                        victim.hurt(game, damage_type, 1.0, Some(direct), Some(causing)),
                        Some(true)
                    );
                }
                let mut player =
                    horizon_client::motion::PlayerMotion::new(game.motion, Vec3::ZERO).unwrap();
                player.entity_id = 7;
                game.player = Some(player);
                crate::game::native_entity_refs::tests::bind_local_player(game, 7, 1);
                game.set_game_mode(horizon_client::command::args::GameMode::Survival);
                let victim = game.entity(7).unwrap();
                assert_eq!(
                    victim.hurt(game, "minecraft:arrow", 1.0, Some(direct), Some(causing)),
                    Some(true)
                );
            })
        });
        assert_eq!(*heard.lock().unwrap(), vec![(300002, 300003); 4]);
    }

    /// A listening probe counting the incoming-damage hooks a hit fires.
    struct Probe(std::sync::Arc<std::sync::Mutex<Vec<u32>>>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Probe {
        fn living_incoming_damage(
            &self,
            _: &mut dyn mod_api::LevelRandomHost,
            event: &mut mod_api::LivingIncomingDamageEvent<'_>,
        ) -> mod_api::Flow {
            self.0.lock().unwrap().push(event.entity as u32);
            mod_api::Flow::Continue
        }
    }

    #[test]
    #[ignore = "daily"]
    fn hurt_routes_to_the_engines_damage_paths() {
        let heard = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "probe",
            Box::new(Probe(heard.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                game.mobs.push(Mob::new(300001, pig, Vec3::ZERO, 0.0));
                let victim = game.entity(300001).unwrap();
                // An accepted hit: taken, the health drops, the damage hooks
                // the engine's own path fires are the ones that fire.
                assert_eq!(
                    victim.hurt(game, "minecraft:generic", 5.0, None, None),
                    Some(true)
                );
                assert_eq!(
                    game.mobs[0].health, 5.0,
                    "the pig took it (10 max health, no armor)"
                );
                // The cooldown: a weaker hit inside the window is refused
                // (`LivingEntity.hurtServer`'s `damageCooldownTime` rule).
                assert_eq!(
                    victim.hurt(game, "minecraft:generic", 1.0, None, None),
                    Some(false)
                );
                assert_eq!(game.mobs[0].health, 5.0, "the window held");
                // The flag refuses all but what bypasses it, and the query
                // answers the same decision the hit ran.
                assert!(game.entity_set_invulnerable(victim, true));
                assert_eq!(
                    victim.hurt(game, "minecraft:generic", 5.0, None, None),
                    Some(false)
                );
                assert_eq!(
                    victim.invulnerable_to_damage(game, "minecraft:generic"),
                    Some(true)
                );
                assert_eq!(
                    victim.invulnerable_to_damage(game, "minecraft:out_of_world"),
                    Some(false),
                    "out of world bypasses the flag"
                );
                assert_eq!(
                    victim.hurt(game, "minecraft:out_of_world", 100.0, None, None),
                    Some(true),
                    "and so does the hit"
                );
                assert!(game.mobs[0].health <= 0.0);
                // The piercing query follows the flag.
                assert_eq!(victim.invulnerable_to_piercing_weapon(game), Some(true));
                // A stale handle reads None and hurts nothing.
                let stale = EntityRef::new(WorldEpoch::new(victim.epoch().get() + 1), 300001);
                assert_eq!(stale.hurt(game, "minecraft:generic", 5.0, None, None), None);
                assert_eq!(
                    stale.invulnerable_to_damage(game, "minecraft:generic"),
                    None
                );
                assert_eq!(stale.invulnerable_to_piercing_weapon(game), None);
            });
        });
        // Every hit that entered the engine's pipeline fired its incoming
        // hook once — the accepted hit, the weaker one the cooldown window
        // refused (the window is checked inside the pipeline) and the
        // flag-bypassing kill — while the flag-refused one never entered.
        assert_eq!(*heard.lock().unwrap(), vec![300001, 300001, 300001]);
    }

    #[test]
    #[ignore = "daily"]
    fn teams_allow_damage_without_a_team() {
        with_game(|game| {
            let zombie = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            game.mobs
                .push(Mob::new(300001, zombie.clone(), Vec3::ZERO, 0.0));
            game.mobs.push(Mob::new(300002, zombie, Vec3::ZERO, 0.0));
            let a = game.entity(300001).unwrap();
            let b = game.entity(300002).unwrap();
            // No team on either side: damage is allowed, and a mob without
            // the flag answers the piercing query false.
            assert_eq!(a.entities_team_damage_allowed(game, b), Some(true));
            assert_eq!(a.invulnerable_to_piercing_weapon(game), Some(false));
            let stale = EntityRef::new(WorldEpoch::new(a.epoch().get() + 1), 300001);
            assert_eq!(stale.entities_team_damage_allowed(game, b), None);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_mob_keeps_its_flag_and_damage_cooldown() {
        with_game(|game| {
            let zombie = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            game.mobs.push(Mob::new(12, zombie, Vec3::ZERO, 0.0));
            let mob = game.entity(12).unwrap();
            assert_eq!(game.entity_permanently_invulnerable(mob), Some(false));
            assert!(game.entity_set_invulnerable(mob, true));
            assert_eq!(game.entity_permanently_invulnerable(mob), Some(true));
            assert!(game.mobs[0].invulnerable_flag);
            assert_eq!(game.entity_damage_cooldown_time(mob), Some(0));
            assert!(game.entity_set_damage_cooldown_time(mob, 20));
            assert_eq!(game.mobs[0].invulnerable, 20);
            assert_eq!(game.entity_damage_cooldown_time(mob), Some(20));
            let stale = EntityRef::new(WorldEpoch::new(mob.epoch().get() + 1), 12);
            assert_eq!(game.entity_permanently_invulnerable(stale), None);
            assert!(!game.entity_set_invulnerable(stale, false));
            assert_eq!(game.entity_damage_cooldown_time(stale), None);
            assert!(!game.entity_set_damage_cooldown_time(stale, 0));
            assert!(game.mobs[0].invulnerable_flag);
        });
    }

    /// arismoko/horizon#916: the permanent flag reaches players and non-mob kinds, and a
    /// player's damage is really refused by it.
    #[test]
    #[ignore = "daily"]
    fn the_flag_reaches_players_and_non_mobs_and_refuses_player_damage() {
        use horizon_client::motion::PlayerMotion;
        super::super::native_entity_refs::tests::with_game(|game| {
            game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
            crate::game::native_entity_refs::tests::bind_local_player(game, 20, 123);
            let player = game.entity(20).unwrap();
            game.armor_stands
                .push(horizon_client::entities::ArmorStand::new(
                    14,
                    Vec3::ZERO,
                    0.0,
                ));
            let stand = game.entity(14).unwrap();

            // A player's flag, on their body, refusing their damage — and
            // `#bypasses_invulnerability` still getting past.
            assert_eq!(game.entity_permanently_invulnerable(player), Some(false));
            assert!(game.entity_set_invulnerable(player, true));
            assert_eq!(game.entity_permanently_invulnerable(player), Some(true));
            game.hurt_player_by("minecraft:generic", 5.0);
            assert_eq!(
                game.player.as_ref().unwrap().health.health(),
                20.0,
                "the flag refused it"
            );
            game.hurt_player_by("minecraft:out_of_world", 100.0);
            assert!(
                game.player.as_ref().unwrap().health.health() <= 0.0,
                "out of world gets past the flag"
            );

            // A stand without saved data reads false, and the write lands in
            // the saved `Invulnerable` tag the item damage path refuses by.
            assert_eq!(game.entity_permanently_invulnerable(stand), Some(false));
            assert!(game.entity_set_invulnerable(stand, true));
            assert_eq!(game.entity_permanently_invulnerable(stand), Some(true));
            let raw = game.persist.raw.get(&14).cloned().unwrap();
            assert!(horizon_client::entity_nbt::flag(&raw, "Invulnerable"));
            // The timer tag rides along the same compound.
            assert!(game.entity_set_invulnerable_time(stand, 12));
            assert_eq!(game.entity_invulnerable_time(stand), Some(12));
            let raw = game.persist.raw.get(&14).cloned().unwrap();
            assert!(matches!(
                raw.get("invulnerable_time"),
                Some(horizon_core::nbt::Tag::Int(12))
            ));
        });
    }

    /// #19578: hurt time reads and writes per living kind (mob, player,
    /// armor stand, dragon), a negative write counts as 0, and a stale
    /// handle answers nothing.
    #[test]
    #[ignore = "daily"]
    fn hurt_time_reads_and_writes_per_living_kind() {
        use horizon_client::motion::PlayerMotion;
        super::super::native_entity_refs::tests::with_game(|game| {
            let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            game.mobs.push(Mob::new(300001, pig, Vec3::ZERO, 0.0));
            let mob = game.entity(300001).unwrap();
            assert_eq!(game.entity_hurt_time(mob), Some(0));
            assert!(game.entity_set_hurt_time(mob, 7));
            assert_eq!(game.mobs[0].hurt_time, 7);
            assert_eq!(game.entity_hurt_time(mob), Some(7));
            assert!(game.entity_set_hurt_time(mob, -3));
            assert_eq!(game.entity_hurt_time(mob), Some(0));

            game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
            crate::game::native_entity_refs::tests::bind_local_player(game, 20, 123);
            let player = game.entity(20).unwrap();
            assert!(game.entity_set_hurt_time(player, 10));
            assert_eq!(game.player.as_ref().unwrap().health.hurt.hurt_time, 10);
            assert_eq!(game.entity_hurt_time(player), Some(10));

            game.armor_stands
                .push(horizon_client::entities::ArmorStand::new(
                    14,
                    Vec3::ZERO,
                    0.0,
                ));
            let stand = game.entity(14).unwrap();
            assert!(game.entity_set_hurt_time(stand, 5));
            assert_eq!(game.entity_hurt_time(stand), Some(5));

            let mut dragon = super::super::dragon::Dragon::new(Vec3::ZERO, 0.0, 0);
            // Its parts take the eight ids after its own.
            dragon.id = 400;
            game.dragon.replace(dragon);
            let dragon = game.entity(400).unwrap();
            assert!(game.entity_set_hurt_time(dragon, 9));
            assert_eq!(game.entity_hurt_time(dragon), Some(9));
            assert_eq!(game.dragon.as_ref().unwrap().hurt_time, 9);

            let stale = EntityRef::new(WorldEpoch::new(player.epoch().get() + 1), 300001);
            assert_eq!(game.entity_hurt_time(stale), None);
            assert!(!game.entity_set_hurt_time(stale, 1));
        });
    }

    /// A lit stone floor under the origin, so a mob's tick survives it.
    fn floor(game: &mut super::Game<'_>) {
        for (x, z) in (-1..=1).flat_map(|x| (-1..=1).map(move |z| (x, z))) {
            let mut chunk = horizon_client::chunk::Chunk::empty(x, z);
            chunk.lit = true;
            game.world.chunks.insert((x, z), std::sync::Arc::new(chunk));
        }
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        for x in -8..8 {
            for z in -8..8 {
                game.world.set(x, 63, z, stone).unwrap();
            }
        }
    }

    /// arismoko/horizon#916: `Entity.invulnerableTime` is its own field — never the living
    /// damage cooldown — on a mob and a player alike, and both survive a
    /// save and load.
    #[test]
    #[ignore = "daily"]
    fn the_entity_timer_never_shares_the_living_cooldown() {
        use horizon_client::motion::PlayerMotion;
        super::super::native_entity_refs::tests::with_game(|game| {
            // The arismoko/horizon#170 recipe: two zombies on a lit stone floor, kept from
            // despawning while their tick runs.
            let zombie = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            game.mobs
                .push(Mob::new(12, zombie.clone(), Vec3::new(0.5, 64.0, 0.5), 0.0));
            game.mobs
                .push(Mob::new(13, zombie, Vec3::new(5.5, 64.0, 0.5), 0.0));
            floor(game);
            let mob = game.entity(12).unwrap();
            let mob_ref = game.mob(game.entity(12).unwrap()).unwrap();
            assert!(mob_ref.set_persistence_required(game));
            assert!(mob_ref.set_no_action_time(game, 650));

            // Different fields, counted down side by side by the base tick.
            assert!(game.entity_set_damage_cooldown_time(mob, 15));
            assert!(game.entity_set_invulnerable_time(mob, 5));
            game.tick_mobs().unwrap();
            assert_eq!(game.entity_damage_cooldown_time(mob), Some(14));
            assert_eq!(game.entity_invulnerable_time(mob), Some(4));
            game.mobs.clear();

            // The player's two, on the same clock.
            game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
            crate::game::native_entity_refs::tests::bind_local_player(game, 20, 123);
            let player = game.entity(20).unwrap();
            assert!(game.entity_set_damage_cooldown_time(player, 7));
            assert!(game.entity_set_invulnerable_time(player, 3));
            game.player.as_mut().unwrap().health.advance_clock();
            assert_eq!(game.entity_damage_cooldown_time(player), Some(6));
            assert_eq!(game.entity_invulnerable_time(player), Some(2));

            // A mob's flag and timer survive a save and a load, as vanilla
            // writes them (`Invulnerable`, `invulnerable_time`).
            game.mobs.push(Mob::new(
                30,
                game.res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone(),
                Vec3::new(0.5, 64.0, 0.5),
                0.0,
            ));
            game.mobs[0].invulnerable_flag = true;
            game.mobs[0].invulnerable_time = 9;
            let tag =
                horizon_client::entity_nbt::mob_to_nbt(&game.mobs[0], [0; 4], None, None, |_| None);
            let back =
                horizon_client::entity_nbt::mob_from_nbt(&tag, game.res.mob_types(), 30, None)
                    .unwrap();
            assert!(back.invulnerable_flag);
            assert_eq!(back.invulnerable_time, 9);
        });
    }

    /// arismoko/horizon#916, review: the window really refuses. A mod sets the timer and the
    /// entity no longer takes damage — nothing but what bypasses
    /// invulnerability — and enemies no longer see it as a target, until the
    /// window closes.
    #[test]
    #[ignore = "daily"]
    fn the_window_refuses_damage_and_hides_the_mob_from_enemies() {
        use horizon_client::mobs::{Damage, DamageKind, Mob};
        use horizon_core::geometry::Vec3;
        super::super::native_entity_refs::tests::with_game(|game| {
            // The arismoko/horizon#170 recipe: two zombies on a lit stone floor, kept from
            // despawning while their tick runs.
            let zombie = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            game.mobs
                .push(Mob::new(12, zombie.clone(), Vec3::new(0.5, 64.0, 0.5), 0.0));
            game.mobs
                .push(Mob::new(13, zombie, Vec3::new(5.5, 64.0, 0.5), 0.0));
            floor(game);
            let victim = game.entity(12).unwrap();
            let enemy = game.entity(13).unwrap();
            let keep = |game: &mut super::Game<'_>| {
                let m = game.mob(game.entity(12).unwrap()).unwrap();
                m.set_persistence_required(game);
                m.set_no_action_time(game, 650);
            };
            keep(game);

            // The window refuses a hit nothing-bypassing; the void goes
            // through (`Entity.isInvulnerableToBase`).
            assert!(game.entity_set_invulnerable_time(victim, 60));
            let before = game.mobs[0].health;
            assert!(!game.mobs[0].damage(
                crate::game::entity::damage_level_of!(game),
                5.0,
                Damage::of(DamageKind::Generic),
            ));
            assert_eq!(game.mobs[0].health, before, "the window refused it");
            assert!(game.mobs[0].damage(
                crate::game::entity::damage_level_of!(game),
                100.0,
                Damage::of(DamageKind::OutOfWorld),
            ));
            assert!(game.mobs[0].health <= 0.0, "the void gets past");

            // `canBeSeenAsEnemy`: the facts enemies ask about carry the window
            // too (`Mob::seen`, `isInvulnerable`).
            game.mobs[0].health = 20.0;
            assert!(game.mobs[0].invulnerable_time > 0);
            assert!(game.mobs[0].is_invulnerable());
            assert!(game.mobs[0].seen(None, game.items()).invulnerable);
            // ...and once the window has run out, the enemy sees it again.
            game.mobs[0].invulnerable_time = 1;
            game.tick_mobs().unwrap();
            assert_eq!(game.mobs[0].invulnerable_time, 0);
            assert!(!game.mobs[0].seen(None, game.items()).invulnerable);
            let _ = enemy;
            keep(game);
        });
    }

    /// arismoko/horizon#916, review round 2: `Entity.setInvulnerable` on a player is the
    /// permanent flag, apart from `Abilities.invulnerable` — the abilities
    /// stay untouched, a survival hit is refused and a creative player's
    /// passes the flag (`isInvulnerableToBase`'s one exception), while the
    /// ability gate (a creative player's own mode) holds even a creative
    /// hit back, as vanilla `Player.hurtServer` does.
    #[test]
    #[ignore = "daily"]
    fn the_players_permanent_flag_is_apart_from_their_abilities() {
        use horizon_client::motion::PlayerMotion;
        super::super::native_entity_refs::tests::with_game(|game| {
            game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
            crate::game::native_entity_refs::tests::bind_local_player(game, 20, 123);
            let player = game.entity(20).unwrap();

            // The window refuses an ordinary hit; a creative player's
            // `player_attack` passes it (`DamageSource.isCreativePlayer`).
            assert!(game.entity_set_invulnerable_time(player, 60));
            game.mob_hits_player(5.0, [0.0; 3], "minecraft:player_attack");
            assert_eq!(
                game.player.as_ref().unwrap().health.health(),
                20.0,
                "the window refused it"
            );
            game.mob_hits_player_from(5.0, [0.0; 3], "minecraft:player_attack", true);
            assert_eq!(
                game.player.as_ref().unwrap().health.health(),
                15.0,
                "a creative player's hit passes the window"
            );
            game.player.as_mut().unwrap().health.invulnerable_time = 0;
            // The landed hit started the hurt cooldown: a later hit must
            // out-damage it to land at all (`LivingEntity.hurtServer`).
            game.player.as_mut().unwrap().health.hurt.cooldown = 0;
            game.player.as_mut().unwrap().health.hurt.last_hurt = 0.0;

            // The permanent flag is not the abilities: set_invulnerable
            // leaves `Abilities.invulnerable` alone.
            assert!(game.entity_set_invulnerable(player, true));
            assert!(
                !game.player.as_ref().unwrap().invulnerable,
                "the abilities are untouched"
            );
            game.mob_hits_player(5.0, [0.0; 3], "minecraft:player_attack");
            assert_eq!(
                game.player.as_ref().unwrap().health.health(),
                15.0,
                "the flag refused the survival hit"
            );
            game.mob_hits_player_from(5.0, [0.0; 3], "minecraft:player_attack", true);
            assert_eq!(
                game.player.as_ref().unwrap().health.health(),
                10.0,
                "and a creative player's hit passes the flag"
            );
            game.player.as_mut().unwrap().health.hurt.cooldown = 0;
            game.player.as_mut().unwrap().health.hurt.last_hurt = 0.0;

            // The ability flag is another gate (`Player.hurtServer`): even a
            // creative player's hit does not pass it, as in vanilla.
            game.player.as_mut().unwrap().invulnerable = true;
            game.mob_hits_player_from(5.0, [0.0; 3], "minecraft:player_attack", true);
            assert_eq!(
                game.player.as_ref().unwrap().health.health(),
                10.0,
                "the ability flag holds even a creative hit back"
            );
        });
    }

    /// The saved flag and window read with the keys built once are the ones read with the keys
    /// built per lookup, for every shape of saved data a non-mob can hold.
    #[test]
    #[ignore = "daily"]
    fn saved_invulnerability_matches_a_key_built_per_lookup() {
        use horizon_core::nbt::Tag;
        super::super::native_entity_refs::tests::with_game(|game| {
            let shapes: Vec<Option<Tag>> = {
                let mut v = vec![
                    None,
                    Some(Tag::Int(3)),
                    Some(Tag::Compound(Default::default())),
                ];
                for flag in [
                    None,
                    Some(Tag::Byte(1)),
                    Some(Tag::Byte(0)),
                    Some(Tag::Int(1)),
                ] {
                    for window in [
                        None,
                        Some(Tag::Int(7)),
                        Some(Tag::Int(-2)),
                        Some(Tag::Byte(5)),
                    ] {
                        let mut map = std::collections::BTreeMap::new();
                        if let Some(f) = &flag {
                            map.insert("Invulnerable".into(), f.clone());
                        }
                        if let Some(w) = &window {
                            map.insert("invulnerable_time".into(), w.clone());
                        }
                        map.insert("Other".into(), Tag::Int(1));
                        v.push(Some(Tag::Compound(map)));
                    }
                }
                v
            };
            for (i, shape) in shapes.into_iter().enumerate() {
                let id = 100 + i as u32;
                match shape.clone() {
                    Some(tag) => {
                        game.persist.raw.insert(id, tag);
                    }
                    None => {
                        game.persist.raw.remove(&id);
                    }
                }
                let new = game.saved_invulnerability(id);
                let old = match &shape {
                    Some(Tag::Compound(map)) => (
                        matches!(
                            map.get(&"Invulnerable".into()),
                            Some(Tag::Byte(1) | Tag::Int(1))
                        ),
                        match map.get(&"invulnerable_time".into()) {
                            Some(Tag::Int(ticks)) => *ticks,
                            _ => 0,
                        },
                    ),
                    _ => (false, 0),
                };
                assert_eq!(new, old, "shape {i}");
            }
        });
    }

    /// arismoko/horizon#916, review: a non-mob's saved window counts down each tick, and the
    /// item damage path refuses by it.
    #[test]
    #[ignore = "daily"]
    fn a_non_mobs_saved_window_counts_down_and_refuses() {
        use horizon_client::entities::ArmorStand;
        use horizon_core::geometry::Vec3;
        super::super::native_entity_refs::tests::with_game(|game| {
            game.armor_stands
                .push(ArmorStand::new(14, Vec3::new(0.5, 64.0, 0.5), 0.0));
            let stand = game.entity(14).unwrap();
            assert!(game.entity_set_invulnerable_time(stand, 20));
            // Entity.baseTick, over the saved tag.
            game.tick_saved_invulnerable_time(14);
            game.tick_saved_invulnerable_time(14);
            assert_eq!(game.entity_invulnerable_time(stand), Some(18));
            // Down to zero it stays, and reads as no window.
            for _ in 0..18 {
                game.tick_saved_invulnerable_time(14);
            }
            assert_eq!(game.entity_invulnerable_time(stand), Some(0));
        });
    }

    /// arismoko/horizon#916, coderabbit: an item outside the entity-ticking chunks does not
    /// tick, so its saved window does not count down in that pass — while
    /// one the pass reaches does.
    #[test]
    #[ignore = "daily"]
    fn an_item_outside_the_ticking_chunks_keeps_its_window() {
        use horizon_client::items::ItemStack;
        use horizon_client::motion::PlayerMotion;
        with_game(|game| {
            // A player's tickets: chunks out of the simulation distance
            // around them do not tick entities.
            game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
            game.update_chunk_tickets();
            let stack = || ItemStack {
                stack_id: horizon_core::provenance::StackId::NONE,
                item: "minecraft:stone".into(),
                count: 1,
                damage: 0,
                extra: None,
            };
            game.spawn_item(stack(), [0.5, 64.0, 0.5], [0.0; 3], 10);
            game.spawn_item(stack(), [100000.5, 64.0, 0.5], [0.0; 3], 10);
            let near = game.entity(game.dropped[0].id).unwrap();
            let far = game.entity(game.dropped[1].id).unwrap();
            assert!(game.entity_set_invulnerable_time(near, 5));
            assert!(game.entity_set_invulnerable_time(far, 5));
            game.tick_items();
            assert_eq!(game.entity_invulnerable_time(near), Some(4));
            assert_eq!(
                game.entity_invulnerable_time(far),
                Some(5),
                "outside the ticking chunks, the window holds"
            );
        });
    }

    /// arismoko/horizon#916, review round 2: the piercing query is `Entity.isInvulnerable()`
    /// — the flag or the open window — for every kind that keeps either.
    #[test]
    #[ignore = "daily"]
    fn the_piercing_query_follows_the_flag_or_the_window_of_every_kind() {
        use horizon_client::entities::ArmorStand;
        use horizon_client::motion::PlayerMotion;
        with_game(|game| {
            let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            game.mobs.push(Mob::new(300001, pig, Vec3::ZERO, 0.0));
            let mob = game.entity(300001).unwrap();
            assert_eq!(mob.invulnerable_to_piercing_weapon(game), Some(false));
            // The window alone, without the flag, answers it.
            assert!(game.entity_set_invulnerable_time(mob, 3));
            assert_eq!(mob.invulnerable_to_piercing_weapon(game), Some(true));
            // A player's flag, apart from the abilities.
            game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
            crate::game::native_entity_refs::tests::bind_local_player(game, 20, 123);
            let player = game.entity(20).unwrap();
            assert!(game.entity_set_invulnerable(player, true));
            assert_eq!(player.invulnerable_to_piercing_weapon(game), Some(true));
            // A saved kind's window, over its tags.
            game.armor_stands
                .push(ArmorStand::new(14, Vec3::new(0.5, 64.0, 0.5), 0.0));
            let stand = game.entity(14).unwrap();
            assert!(game.entity_set_invulnerable_time(stand, 5));
            assert_eq!(stand.invulnerable_to_piercing_weapon(game), Some(true));
        });
    }

    /// arismoko/horizon#916, review round 2: a player the flag or the window covers is no
    /// mob's target — the write handle's facts, the goal view, and
    /// `asValidTarget` behind both.
    #[test]
    #[ignore = "daily"]
    fn a_flagged_player_is_no_ones_target() {
        use super::Target;
        use horizon_client::motion::PlayerMotion;
        with_game(|game| {
            let zombie = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            game.mobs
                .push(Mob::new(300001, zombie, Vec3::new(0.5, 64.0, 0.5), 0.0));
            game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
            crate::game::native_entity_refs::tests::bind_local_player(game, 20, 123);
            let player = game.entity(20).unwrap();
            // Survival and alive: a zombie takes the player as a target.
            assert!(game.native_mob_valid_target(&game.mobs[0], Target::Player));
            // The flag alone, with every ability untouched, refuses it.
            assert!(game.entity_set_invulnerable(player, true));
            assert!(
                !game.player.as_ref().unwrap().invulnerable,
                "the abilities stay untouched"
            );
            assert!(!game.native_mob_valid_target(&game.mobs[0], Target::Player));
            assert!(
                game.player_view().unwrap().invulnerable,
                "the goal view agrees"
            );
            assert!(
                game.player_view().unwrap().entity_invulnerable,
                "the permanent flag is Entity.isInvulnerable"
            );
            // The window refuses it too, until it closes.
            assert!(game.entity_set_invulnerable(player, false));
            assert!(game.entity_set_invulnerable_time(player, 2));
            assert!(!game.native_mob_valid_target(&game.mobs[0], Target::Player));
            assert!(game.entity_set_invulnerable_time(player, 0));
            assert!(game.native_mob_valid_target(&game.mobs[0], Target::Player));
            // The invulnerable ability alone is `canBeSeenAsEnemy`'s term,
            // not `Entity.isInvulnerable`'s: the view splits the two, so a
            // warden (which asks the entity one) still targets this player.
            game.player.as_mut().unwrap().invulnerable = true;
            let view = game.player_view().unwrap();
            assert!(view.invulnerable, "the ability-inclusive view");
            assert!(!view.entity_invulnerable, "no permanent flag and no window");
            game.player.as_mut().unwrap().invulnerable = false;
        });
    }

    /// arismoko/horizon#916, review round 2: a stand the flag or the window covers refuses a
    /// survival punch — no wobble, no break — while a creative player's hit
    /// passes both, as `DamageSource.isCreativePlayer` does.
    #[test]
    #[ignore = "daily"]
    fn a_saved_stand_refuses_the_punch_that_would_break_it() {
        use horizon_client::entities::ArmorStand;
        with_game(|game| {
            game.armor_stands
                .push(ArmorStand::new(14, Vec3::new(0.5, 64.0, 0.5), 0.0));
            let stand = game.entity(14).unwrap();
            // The window refuses even the first hit's wobble.
            assert!(game.entity_set_invulnerable_time(stand, 5));
            assert!(!game.punch_armor_stand(0));
            assert_eq!(game.armor_stands.len(), 1);
            // The flag holds the breaking second hit back in survival.
            assert!(game.entity_set_invulnerable(stand, true));
            assert!(!game.punch_armor_stand(0));
            assert!(!game.punch_armor_stand(0));
            assert_eq!(game.armor_stands.len(), 1, "still standing");
            // A creative player's hit passes the flag.
            game.creative = true;
            assert!(game.punch_armor_stand(0));
            assert_eq!(game.armor_stands.len(), 0);
        });
    }

    /// `ArmorStand.hurtServer` refuses an invisible stand's hit outright: even
    /// a creative player's punch, which would break a visible one, leaves it.
    #[test]
    #[ignore = "daily"]
    fn an_invisible_stand_refuses_even_a_creative_punch() {
        use horizon_client::entities::ArmorStand;
        with_game(|game| {
            let mut stand = ArmorStand::new(15, Vec3::new(0.5, 64.0, 0.5), 0.0);
            stand.invisible = true;
            game.armor_stands.push(stand);
            game.creative = true;
            assert!(!game.punch_armor_stand(0));
            assert_eq!(game.armor_stands.len(), 1, "still standing");
        });
    }

    /// arismoko/horizon#916, review round 2: the player's flag and window ride the save —
    /// `sync_level` writes them, `load_saved_state_once` reads them back.
    #[test]
    #[ignore = "daily"]
    fn the_players_flag_and_window_ride_the_save() {
        use horizon_client::motion::PlayerMotion;
        use horizon_core::nbt::Tag;
        with_game(|game| {
            game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
            crate::game::native_entity_refs::tests::bind_local_player(game, 20, 123);
            let player = game.entity(20).unwrap();
            assert!(game.entity_set_invulnerable(player, true));
            assert!(game.entity_set_invulnerable_time(player, 7));
            // Entity.saveWithoutId: the flag always, the window while open.
            game.sync_level();
            let saved = game.level.player_extra.clone().unwrap();
            assert!(matches!(saved.get("Invulnerable"), Some(Tag::Byte(1))));
            assert!(matches!(saved.get("invulnerable_time"), Some(Tag::Int(7))));
            // A later load restores both onto the body.
            game.player
                .as_mut()
                .unwrap()
                .health
                .permanently_invulnerable = false;
            game.player.as_mut().unwrap().health.invulnerable_time = 0;
            let mut pending = true;
            game.player
                .as_mut()
                .unwrap()
                .load_saved_state_once(&mut pending, &game.level)
                .unwrap();
            assert!(
                game.player
                    .as_ref()
                    .unwrap()
                    .health
                    .permanently_invulnerable
            );
            assert_eq!(game.entity_invulnerable_time(player), Some(7));
        });
    }

    /// arismoko/horizon#916, review round 2: the dragon's saved flag refuses `/damage`
    /// except from a creative player — the one refusal every saved kind
    /// shares (`saved_refuses_damage`).
    #[test]
    #[ignore = "daily"]
    fn the_dragons_saved_flag_refuses_all_but_a_creative_player() {
        use super::super::dragon::Dragon;
        use horizon_client::mobs::DamageKind;
        super::super::native_entity_refs::tests::with_game(|game| {
            let mut dragon = Dragon::new(Vec3::ZERO, 0.0, 0);
            dragon.id = 15;
            game.dragon.replace(dragon);
            let entity = game.entity(15).unwrap();
            assert!(game.entity_set_invulnerable(entity, true));

            // Match cmd_damage's normalized direct and causing player source.
            let source = (
                Some(super::Target::Player),
                Some(super::Target::Player),
                None,
            );
            let before = game.dragon.as_ref().unwrap().health;
            // A survival player's blow: refused.
            game.creative = false;
            assert!(!game.command_damage_dragon(
                15,
                10.0,
                "minecraft:generic",
                DamageKind::Generic,
                source,
            ));
            assert_eq!(game.dragon.as_ref().unwrap().health, before);
            // A creative player's blow passes the flag (`isCreativePlayer`).
            game.creative = true;
            assert!(game.command_damage_dragon(
                15,
                10.0,
                "minecraft:generic",
                DamageKind::Generic,
                source,
            ));
            assert!(game.dragon.as_ref().unwrap().health < before);
            // And the void needs no creative help (`#bypasses_invulnerability`).
            game.creative = false;
            assert!(game.command_damage_dragon(
                15,
                1000.0,
                "minecraft:out_of_world",
                DamageKind::OutOfWorld,
                source,
            ));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn client_reads_damage_timers_for_local_player_and_tracked_mobs() {
        use super::super::execution_role::ExecutionRole;
        use horizon_client::motion::PlayerMotion;
        use horizon_protocol::connection::Pipe;

        with_game(|game| {
            game.options.execution_role = ExecutionRole::Client;
            game.options.dedicated = None;
            let (client, _server) = Pipe::pair();
            game.connect_local(client, "DamageTimerClient").unwrap();
            let remote = game.remote.as_mut().unwrap();
            remote.logged_in = true;
            remote.entity_id = 7;
            remote.profile = 42;

            let mut player_motion = PlayerMotion::new(game.motion, Vec3::ZERO).unwrap();
            player_motion.health.invulnerable_time = 11;
            player_motion.health.hurt.cooldown = 16;
            game.player = Some(player_motion);

            // Tracked mob on client.
            game.spawn_entity(15, 15, "minecraft:pig", [2.0, 0.0, 0.0], [0.0; 3]);
            let mob_entry = game.mobs.iter_mut().find(|m| m.id == 15).unwrap();
            mob_entry.invulnerable_time = 9;
            mob_entry.invulnerable = 18;

            // Untracked mob in local list (not known to remote tracker).
            let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            let mut untracked_mob = Mob::new(16, pig, Vec3::ZERO, 0.0);
            untracked_mob.invulnerable_time = 5;
            untracked_mob.invulnerable = 12;
            game.mobs.push(untracked_mob);

            // Tracked unsupported entity (armor stand): client keeps no invulnerable_time for it.
            game.spawn_entity(17, 17, "minecraft:armor_stand", [3.0, 0.0, 0.0], [0.0; 3]);

            let player = game.entity(7).unwrap();
            let mob = game.entity(15).unwrap();
            let stand = game.entity(17).unwrap();
            let untracked = EntityRef::new(player.epoch(), 16);
            let stale = EntityRef::new(WorldEpoch::new(player.epoch().get() + 1), 7);

            // Verify reads through the ClientHost trait (what client HUD mods receive).
            let client_host: &dyn mod_api::ClientHost = &*game;
            assert_eq!(player.invulnerable_time(client_host), Some(11));
            assert_eq!(player.damage_cooldown_time(client_host), Some(16));
            assert_eq!(mob.invulnerable_time(client_host), Some(9));
            assert_eq!(mob.damage_cooldown_time(client_host), Some(18));
            assert_eq!(stand.invulnerable_time(client_host), None);
            assert_eq!(stand.damage_cooldown_time(client_host), None);
            assert_eq!(untracked.invulnerable_time(client_host), None);
            assert_eq!(untracked.damage_cooldown_time(client_host), None);
            assert_eq!(stale.invulnerable_time(client_host), None);
            assert_eq!(stale.damage_cooldown_time(client_host), None);

            // Writes remain refused on a client.
            assert!(!game.entity_set_invulnerable_time(player, 0));
            assert!(!game.entity_set_damage_cooldown_time(player, 0));
            assert!(!game.entity_set_invulnerable_time(mob, 0));
            assert!(!game.entity_set_damage_cooldown_time(mob, 0));
        });
    }
}
