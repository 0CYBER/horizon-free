//! Loot rolls with a mod listening to `enchanted_entity_loot`.

use super::Game;
use super::commands::Target;
use super::creatures::{death_hurt_source, from_loot};
use horizon_client::items::{ItemStack, Items};
use horizon_client::mobs::drops::{DeathRolls, PlainRolls, roll_asked, roll_entity_table};
use horizon_client::random_sequences::RandomSequences;
use horizon_core::random::LegacyRandom;
use horizon_world::loot::{EntityLootParams, LootDamage, LootEntity, LootStack};
use mod_api::entity::health::HurtSource;
use mod_api::{EntityRef, LivingRef};

/// A table's rolls with a mod listening to `enchanted_entity_loot`: the
/// randoms stay in the game, where the listener's host reaches them.
pub(in crate::game) struct ListenedRolls<'g, 'a, 'h> {
    game: &'g mut Game<'a>,
    entity: LivingRef,
    source: &'h HurtSource<'h>,
    /// `LootContextParams.ATTACKING_ENTITY`.
    attacker: Option<EntityRef>,
}

impl<'g, 'a, 'h> ListenedRolls<'g, 'a, 'h> {
    /// A death's rolls: its attacker is the blow's causing entity.
    pub(in crate::game) fn new(
        game: &'g mut Game<'a>,
        entity: LivingRef,
        source: &'h HurtSource<'h>,
    ) -> Self {
        let attacker = u32::try_from(source.causing)
            .ok()
            .filter(|id| *id != 0)
            .map(|id| EntityRef::new(entity.entity().epoch(), id));
        Self {
            game,
            entity,
            source,
            attacker,
        }
    }
}

impl DeathRolls for ListenedRolls<'_, '_, '_> {
    fn sequences(&mut self) -> &mut RandomSequences {
        &mut self.game.rand_sequences
    }
    fn level_random(&mut self) -> &mut LegacyRandom {
        &mut self.game.world.random
    }
    fn asks_enchanted_level(&self) -> bool {
        true
    }
    fn target_nbt(&mut self) -> Option<horizon_core::nbt::Tag> {
        let target = self.game.native_living_target(self.entity)?;
        self.game.entity_tag_to_compare(target)
    }
    fn enchanted_level(&mut self, enchantment: &str, level: i32) -> i32 {
        let Ok(id) = mod_api::Identifier::parse(enchantment) else {
            return level;
        };
        let mut asked = level.max(0) as u32;
        self.game.native_enchanted_entity_loot(
            self.entity,
            self.source,
            self.attacker,
            &id,
            &mut asked,
        );
        i32::try_from(asked).unwrap_or(i32::MAX)
    }
}

/// `/loot ... kill`'s roll (`LootCommand.dropKillLoot`).
pub(in crate::game) struct KillRoll<'a> {
    /// The target's table (`Entity.getLootTable`).
    pub(in crate::game) table: &'a str,
    pub(in crate::game) target: Target,
    /// `LootContextParams.ATTACKING_ENTITY`: the command's source.
    pub(in crate::game) killer: Option<Target>,
    /// `LootContextParams.LAST_DAMAGE_PLAYER` is set.
    pub(in crate::game) by_player: bool,
    pub(in crate::game) held: Option<&'a ItemStack>,
    pub(in crate::game) keep_empty: bool,
}

impl Game<'_> {
    /// `LootTable.getRandomItems` of an entity's table, as its death rolls it. A mod listening to
    /// `enchanted_entity_loot` is asked about `living`, hit by `hurt`.
    pub(in crate::game) fn roll_death_table(
        &mut self,
        living: Option<LivingRef>,
        hurt: &HurtSource<'_>,
        table: &str,
        params: &EntityLootParams,
        seed: i64,
    ) -> Vec<LootStack> {
        let Some(loot) = self.server_loot.get() else {
            return Vec::new();
        };
        let world_seed = self.level.seed;
        let place = self.loot_place_at(params.origin.unwrap_or_default(), None);
        let listened = mod_api::__private::listened(mod_api::HookId::EnchantedEntityLoot);
        horizon_world::loot::with_native_loot_place(place, || match living.filter(|_| listened) {
            Some(living) => {
                let mut rolls = ListenedRolls::new(self, living, hurt);
                roll_entity_table(&loot, world_seed, table, params, &mut rolls, seed)
            }
            None => {
                let mut rolls = PlainRolls {
                    sequences: &mut self.rand_sequences,
                    level_random: &mut self.world.random,
                };
                roll_entity_table(&loot, world_seed, table, params, &mut rolls, seed)
            }
        })
    }
    /// `LivingEntity.dropFromLootTable` for guest `conn`, who died as `entity` of `hurt`: what
    /// `minecraft:entities/player` gives, an empty table that data packs fill. `projectile` is
    /// the type of the one that hit them, gone by now. `killer` is the player who hurt them
    /// last, `None` inside for the one in place.
    pub(in crate::game) fn guest_death_loot(
        &mut self,
        conn: u32,
        entity: i32,
        hurt: &HurtSource<'_>,
        projectile: Option<&str>,
        killer: Option<Option<u32>>,
    ) -> Vec<ItemStack> {
        const TABLE: &str = "minecraft:entities/player";
        let rolls = (self.ui.rules).bool_at(horizon_client::gamerules::vanilla::MOB_DROPS)
            && (self.server_loot.get()).is_some_and(|loot| loot.has_table(TABLE));
        if !rolls {
            return Vec::new();
        }
        let source = self.blow_loot_entity(hurt.causing);
        let direct = match projectile {
            Some(kind) => Some(LootEntity {
                kind: kind.into(),
                ..Default::default()
            }),
            None if hurt.direct == hurt.causing => source.clone(),
            None => self.blow_loot_entity(hurt.direct),
        };
        let this = self.killer_loot_entity(Some(conn));
        let params = EntityLootParams {
            origin: this.position,
            this,
            damage: Some(LootDamage {
                kind: hurt.damage_type.into(),
                source,
                direct,
                is_direct: Some(hurt.direct == hurt.causing),
            }),
            luck: killer.map_or(0.0, |guest| self.player_luck_for(guest)),
            player: killer.map(|guest| self.killer_loot_entity(guest)),
        };
        let living = self.effect_living_ref(Some(entity));
        self.roll_death_table(living, hurt, TABLE, &params, 0)
            .iter()
            .filter(|stack| !stack.is_empty())
            .map(from_loot)
            .collect()
    }
    /// The entity `id` of a killing blow; a mob gone in its own blast keeps its type.
    fn blow_loot_entity(&mut self, id: i32) -> Option<LootEntity> {
        let id = id as u32;
        let target = self
            .entity(id)
            .and_then(|entity| self.native_entity_target(entity));
        if let Some(target) = target {
            return self.death_loot_entity(target);
        }
        let (_, kind) = (self.combat.exploded_kinds.iter()).rfind(|(mob, _)| *mob == id)?;
        Some(LootEntity {
            powered: self.combat.charged_exploders.contains(&id),
            ..LootEntity::new(kind)
        })
    }
    /// The entity `/loot ... kill` names, with a mod to ask: `EnchantedEntityLootEvent`
    /// needs a `LivingEntity`, and a table of any other entity is not asked about.
    fn listened_kill_target(&self, target: Target) -> Option<LivingRef> {
        if !mod_api::__private::listened(mod_api::HookId::EnchantedEntityLoot) {
            return None;
        }
        let (Target::Mob(_)
        | Target::Stand(_)
        | Target::Dragon(_)
        | Target::Player
        | Target::Guest(_)) = target
        else {
            return None;
        };
        self.effect_living_ref(Some(self.network_entity_id(target)?))
    }
    /// The drops of `/loot ... kill`, from the table's random sequence, else
    /// the level random. It reads levels as a death does, and a mod listening
    /// to `enchanted_entity_loot` is asked: the damage is `magic()`, as
    /// vanilla's, whose source names nobody, so the attacker is the command's.
    pub(in crate::game) fn roll_kill_loot(&mut self, kill: KillRoll<'_>) -> Vec<ItemStack> {
        let KillRoll {
            table,
            target,
            killer,
            by_player,
            held,
            keep_empty,
        } = kill;
        // LootCommand.dropKillLoot supplies the selected live entity as THIS_ENTITY.
        let mut live_target = self.death_loot_entity(target);
        let loot = live_target.as_ref().and_then(|_| {
            horizon_client::structure_blocks::loot_data(
                &self.options.resources,
                &self.pack_files(),
                self.res.item_defaults(),
            )
        });
        let matcher = |predicate: &serde_json::Value, entity: &horizon_world::loot::LootEntity| {
            loot.as_ref()
                .is_some_and(|data| data.entity_matches(predicate, Some(entity)))
        };
        // The listeners get the game, so the roll holds its own share of the items.
        let listened = self
            .server_items
            .clone()
            .zip(self.listened_kill_target(target));
        let sequence = world_items!(self).loot_sequence(table);
        let Some((items, entity)) = listened else {
            // Without a listener the target cannot change during the roll.
            if let Some(entity) = &mut live_target
                && world_items!(self).loot_may_copy_data(table)
            {
                entity.nbt = self.entity_tag_to_compare(target);
            }
            let live_target = live_target.as_ref();
            let items = world_items!(self);
            return match sequence {
                Some(id) => {
                    let random = self.rand_sequences.get(&id, self.level.seed);
                    if let Some(target) = live_target {
                        items.entity_drops_with_target(
                            table, by_player, held, target, &matcher, random, keep_empty,
                        )
                    } else {
                        items.entity_drops_for_command(table, by_player, held, random, keep_empty)
                    }
                }
                None => {
                    if let Some(target) = live_target {
                        items.entity_drops_with_target(
                            table,
                            by_player,
                            held,
                            target,
                            &matcher,
                            &mut self.world.random,
                            keep_empty,
                        )
                    } else {
                        items.entity_drops_for_command(
                            table,
                            by_player,
                            held,
                            &mut self.world.random,
                            keep_empty,
                        )
                    }
                }
            };
        };
        let epoch = entity.entity().epoch();
        let attacker = killer
            .and_then(|t| self.network_entity_id(t))
            .map(|id| EntityRef::new(epoch, id as u32));
        let seed = self.level.seed;
        let source = death_hurt_source("minecraft:magic", 0);
        let mut rolls = ListenedRolls {
            game: self,
            entity,
            source: &source,
            attacker,
        };
        let items: &Items = &items;
        let live_target = live_target.as_ref();
        match sequence {
            Some(id) => roll_asked(
                &mut rolls,
                |r| r.sequences().get(&id, seed),
                |random, ask, nbt| {
                    if let Some(target) = live_target {
                        items.entity_drops_asked_with_target(
                            table, by_player, held, target, &matcher, random, ask, nbt, keep_empty,
                        )
                    } else {
                        items.entity_drops_asked(table, by_player, held, random, ask, keep_empty)
                    }
                },
            ),
            None => roll_asked(
                &mut rolls,
                |r| r.level_random(),
                |random, ask, nbt| {
                    if let Some(target) = live_target {
                        items.entity_drops_asked_with_target(
                            table, by_player, held, target, &matcher, random, ask, nbt, keep_empty,
                        )
                    } else {
                        items.entity_drops_asked(table, by_player, held, random, ask, keep_empty)
                    }
                },
            ),
        }
    }
}
