//! Block callbacks shared by thrown projectiles, firework rockets and fishing bobbers.
use super::{Game, creatures::ProjectileHitter};
use horizon_client::{
    Result,
    arrows::{ArrowEvent, BlockReaction, burning_reaction},
    mobs::Who,
};
use horizon_core::{geometry::Vec3, position::BlockPos};
use horizon_world::level::classes::Class;

impl Game<'_> {
    /// The common block-state callbacks before projectile-specific breaking.
    pub(super) fn projectile_block_impact(
        &mut self,
        projectile: &ProjectileHitter,
        pos: [i32; 3],
        at: Vec3,
        face: [i32; 3],
    ) -> Result<()> {
        self.bell_projectile_hit(projectile, pos, at, face);
        self.amethyst_projectile_hit(pos);
        // The level is built only for a big dripleaf.
        if self.with_level_at_class(pos, Class::BigDripleaf, |blocks, level, ticks| {
            blocks.big_dripleaf_projectile_hit(
                level,
                ticks,
                BlockPos::new(pos[0], pos[1], pos[2]),
                projectile.id,
            )
        }) {
            self.process_level_events()?;
        }
        Ok(())
    }

    /// `onProjectileHit` of TNT, campfires and candles: the burning `p` lights the block at `pos`.
    pub(super) fn burning_projectile_hit(
        &mut self,
        p: &ProjectileHitter,
        owner_uuid: Option<[i32; 4]>,
        pos: [i32; 3],
    ) {
        let state = self.world.block(pos[0], pos[1], pos[2]);
        let Some(reaction) = burning_reaction(&self.pack.assets.registry, self.res.facts(), state)
        else {
            return;
        };
        let pos = BlockPos::new(pos[0], pos[1], pos[2]);
        if let Some(event) = self.projectile_reaction((p.owner, p.guest, owner_uuid), pos, reaction)
        {
            self.arrow_event(p.position, event);
        }
    }

    /// `reaction` of the block at `pos` to a burning projectile with this owner, guest and owner UUID,
    /// if a mob's may change it (`Projectile.mayInteract`); a player is asked as the event lands.
    pub(super) fn projectile_reaction(
        &self,
        (owner, guest, owner_uuid): (Option<Who>, Option<u32>, Option<[i32; 4]>),
        pos: BlockPos,
        reaction: BlockReaction,
    ) -> Option<ArrowEvent> {
        let shooter = match owner {
            Some(Who::Mob(owner)) => Some(owner),
            Some(Who::Player) => None,
            None => self.non_player_owner(owner_uuid),
        };
        let may_interact = shooter.is_none_or(|id| self.can_entity_grief(Some(id)));
        (may_interact || matches!(reaction, BlockReaction::LightCandle(_))).then_some(
            ArrowEvent::Block {
                pos,
                reaction,
                owner,
                guest,
                owner_uuid,
            },
        )
    }

    /// Whether powder snow at `pos` melts when it puts out a shot with this owner, guest and owner UUID
    /// (`PowderSnowBlock.entityInside`).
    pub(super) fn shot_melts_snow(
        &self,
        (owner, guest, owner_uuid): (Option<Who>, Option<u32>, Option<[i32; 4]>),
        pos: [i32; 3],
    ) -> bool {
        let at = BlockPos::new(pos[0], pos[1], pos[2]);
        self.is_powder_snow(pos)
            && self.can_entity_grief(None)
            && self
                .projectile_reaction((owner, guest, owner_uuid), at, BlockReaction::PutOut)
                .is_some()
            && self.player_shot_may_interact(owner, guest, owner_uuid, at) != Some(false)
    }

    /// `TargetBlock.onProjectileHit`: a target block takes its power from
    /// where the projectile landed and resets after 20 ticks for an arrow, 8
    /// for any other projectile. A player's shot counts as a target hit;
    /// `nbt` saves the projectile as it hit, for the predicate's `nbt`.
    pub(super) fn target_block_hit(
        &mut self,
        p: &ProjectileHitter,
        nbt: impl FnOnce(&mut Self) -> Option<horizon_core::nbt::Tag>,
        pos: [i32; 3],
        at: Vec3,
        face: [i32; 3],
    ) {
        let block = BlockPos::new(pos[0], pos[1], pos[2]);
        let arrow = p.arrow;
        let location = [at.x, at.y, at.z];
        // The level is built only for a target block.
        let hit = self.with_level_at_class(pos, Class::Target, |b, level, ticks| {
            b.target_projectile_hit(level, ticks, block, location, face, arrow)
        });
        if let Some(strength) = hit {
            let _ = self.process_level_events();
            self.native_target_hit(self.dim.id(), pos, strength);
            if p.owner == Some(Who::Player) && (p.guest.is_none() || p.guest == self.lan_acting) {
                self.award_custom_stat("target_hit", 1);
                let projectile = self.projectile_view(p.kind, p.position, nbt);
                self.trigger_target_hit(&projectile, strength);
            }
        }
    }
}

#[cfg(test)]
mod candle_tests {
    use horizon_client::{
        arrows::{BlockReaction, burning_reaction},
        blocks::BlockFacts,
    };

    /// `onProjectileHit` lights an `AbstractCandleBlock`, whatever its id says. The lamp stands
    /// in for a mod's candle, and the candle for a mod's block that only has such a name.
    #[test]
    #[ignore = "daily"]
    fn a_burning_projectile_knows_a_candle_by_its_class_not_its_id() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let registry = &game.pack.assets.registry;
            for (block, class, lights) in [
                ("minecraft:redstone_lamp", "AbstractCandleBlock", true),
                ("minecraft:candle", "RedstoneLampBlock", false),
            ] {
                let block_state = registry.default_state(block).unwrap();
                let mut states = game.res.facts().states.iter().cloned().collect::<Vec<_>>();
                states[block_state.0 as usize].classes = [class.into()].into();
                let facts = BlockFacts {
                    states: states.into(),
                    air: game.res.facts().air,
                    woods: Default::default(),
                    sign_texts: Default::default(),
                    experience: Default::default(),
                    contacts: Default::default(),
                };
                let lit = matches!(
                    burning_reaction(registry, &facts, block_state),
                    Some(BlockReaction::LightCandle(_))
                );
                assert_eq!(lit, lights, "{block}");
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::{native_entity_refs::tests::with_game, trident::ThrownTrident};
    use horizon_client::projectiles::{Hit, Projectile, ProjectileKind};

    const POS: [i32; 3] = [8, 64, 8];

    /// `onProjectileHit` of TNT, campfires and candles takes any burning projectile; all but the
    /// candles ask `Projectile.mayInteract`, which is mob_griefing for a mob's, or a mod's answer
    /// for that mob, also when only the saved `Owner` names it.
    #[test]
    #[ignore = "daily"]
    fn burning_tridents_and_fireballs_light_tnt_campfires_and_candles() {
        struct DenyPig;
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for DenyPig {
            fn entity_mob_griefing(
                &self,
                _: &dyn mod_api::Host,
                event: &mut mod_api::EntityMobGriefingEvent,
            ) {
                event.can_grief &= event.entity.id() != 72;
            }
        }
        let mods = vec![mod_api::ModEntry::new("deny", Box::new(DenyPig))].into();
        let run = |game: &mut Game<'_>| {
            let empty = horizon_client::chunk::Chunk::empty(0, 0);
            game.world.chunks.insert((0, 0), std::sync::Arc::new(empty));
            // The forced chunk ticks entities once its ticket is applied.
            game.tickets.update(None);
            let registry = &game.pack.assets.registry.clone();
            let lights = |game: &mut Game<'_>, name: &str, hit: &dyn Fn(&mut Game<'_>)| {
                let state = registry.default_state(name).unwrap();
                let mut unlit = registry.state(state).unwrap().clone();
                if name != "minecraft:tnt" {
                    unlit.properties.insert("lit".into(), "false".into());
                }
                let unlit = registry.resolve(&unlit).unwrap();
                game.world.set(POS[0], POS[1], POS[2], unlit).unwrap();
                game.tnts.clear();
                hit(game);
                let left = game.world.block(POS[0], POS[1], POS[2]);
                let left = registry.state(left).unwrap();
                if name == "minecraft:tnt" {
                    assert_eq!(left.name == "minecraft:air", game.tnts.len() == 1);
                    left.name == "minecraft:air"
                } else {
                    assert_eq!(left.name, name);
                    left.properties.get("lit").is_some_and(|v| &**v == "true")
                }
            };
            let trident = |fire: i32| {
                move |game: &mut Game<'_>| {
                    let mut t = ThrownTrident::remote(83, Vec3::new(7.5, 64.2, 8.5), 0.0, 0.0);
                    t.velocity = Vec3::new(1.5, 0.0, 0.0);
                    t.fire_ticks = fire;
                    game.tridents.push(t);
                    game.tick_tridents();
                    assert!(game.tridents[0].in_ground);
                    game.tridents.clear();
                }
            };
            let fireball = |griefing: &'static str| {
                move |game: &mut Game<'_>| {
                    assert!(game.ui.rules.set_string("mob_griefing", griefing));
                    let at = Vec3::new(8.0, 64.2, 8.5);
                    let owner = Some(Who::Mob(5));
                    let mut p = Projectile::new(ProjectileKind::SmallFireball, at, owner);
                    p.fire_ticks = 20;
                    let face = [-1, 0, 0];
                    game.projectile_hit(&p, Hit::Block { pos: POS, at, face })
                        .unwrap();
                }
            };
            for (name, without_griefing) in [
                ("minecraft:tnt", false),
                ("minecraft:campfire", false),
                ("minecraft:candle", true),
            ] {
                assert!(lights(game, name, &trident(100)), "{name}");
                assert!(!lights(game, name, &trident(0)), "{name}, no fire");
                assert!(lights(game, name, &fireball("true")), "{name}, fireball");
                let lit = lights(game, name, &fireball("false"));
                assert_eq!(lit, without_griefing, "{name}, no mob_griefing");
            }
            assert!(game.ui.rules.set_string("mob_griefing", "true"));
            for (id, denied) in [(72, true), (73, false)] {
                let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                let at = Vec3::new(2.5, 64.0, 2.5);
                game.mobs
                    .push(horizon_client::mobs::Mob::new(id, pig, at, 0.0));
                let uuid = [1, 2, 3, id as i32];
                game.persist.uuids.insert(id, uuid);
                let mut p = Projectile::new(ProjectileKind::Snowball, at, None);
                p.owner_uuid = Some(uuid);
                let burns = |game: &mut Game<'_>| {
                    game.burning_projectile_hit(&ProjectileHitter::of(&p), p.owner_uuid, POS);
                };
                assert_eq!(lights(game, "minecraft:tnt", &burns), !denied, "{id}, TNT");
                let pot = registry.default_state("minecraft:decorated_pot").unwrap();
                game.world.set(POS[0], POS[1], POS[2], pot).unwrap();
                game.projectile_breaks_block(&p, POS);
                let stays = game.world.block(POS[0], POS[1], POS[2]) == pot;
                assert_eq!(stays, denied, "{id}, pot");
            }
        };
        mod_platform::testing::with_mods(mods, || with_game(run));
    }
}
