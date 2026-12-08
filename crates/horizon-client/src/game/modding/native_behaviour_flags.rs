//! A mob's behaviour switches for mods: targetable, leashable, navigation ticks under `NoAI`, and
//! the tracking and activation ranges. Horizon's own, not vanilla's, kept on the mob
//! (`Mob::behaviour`) and not saved with it: a mod sets them again when the mob loads.
use super::{Game, commands::Target};
use horizon_client::mobs::{Mob, behaviour_flags::range_accepted};
use mod_api::{EntityRef, MobRef};

impl Game<'_> {
    /// The live mob an entity handle names, for a read.
    fn flag_mob(&self, entity: EntityRef) -> Option<&Mob> {
        let Target::Mob(id) = self.native_entity_target(entity)? else {
            return None;
        };
        self.mobs.iter().find(|m| m.id == id && !m.removed)
    }

    /// The live mob an entity handle names, to switch something on it.
    fn flag_mob_mut(&mut self, entity: EntityRef) -> Option<&mut Mob> {
        let Target::Mob(id) = self.native_entity_target(entity)? else {
            return None;
        };
        self.mobs.iter_mut().find(|m| m.id == id && !m.removed)
    }

    /// Whether other mobs' target selection may pick the mob. None for anything but a mob.
    pub(super) fn entity_targetable(&self, entity: EntityRef) -> Option<bool> {
        Some(!self.flag_mob(entity)?.behaviour.untargetable)
    }

    /// Takes the mob out of (`false`) or back into every other mob's target selection. A mob
    /// that has it as its target drops it at its next check. False for anything but a mob.
    pub(super) fn entity_set_targetable(&mut self, entity: EntityRef, targetable: bool) -> bool {
        self.flag_mob_mut(entity)
            .map(|m| m.behaviour.untargetable = !targetable)
            .is_some()
    }

    /// Whether a player's lead may be put on the mob, as far as a mod's switch goes (a species
    /// that takes no lead in vanilla stays refused). None for anything but a mob.
    pub(super) fn entity_leashable(&self, entity: EntityRef) -> Option<bool> {
        Some(!self.flag_mob(entity)?.behaviour.unleashable)
    }

    /// Refuses (`false`) or allows again a player's lead on the mob. A lead it already holds is
    /// kept. False for anything but a mob.
    pub(super) fn entity_set_leashable(&mut self, entity: EntityRef, leashable: bool) -> bool {
        self.flag_mob_mut(entity)
            .map(|m| m.behaviour.unleashable = !leashable)
            .is_some()
    }

    /// Whether a `NoAI` mob's navigation and move control run. None for anything but a mob.
    pub(super) fn mob_navigation_ticks(&self, mob: MobRef) -> Option<bool> {
        Some(self.flag_mob(mob.entity())?.behaviour.navigation_ticks)
    }

    /// Lets a `NoAI` mob follow the path or move a mod gave it (`true`), or stops it (`false`).
    /// False for anything but a mob.
    pub(super) fn mob_set_navigation_ticks(&mut self, mob: MobRef, ticks: bool) -> bool {
        self.flag_mob_mut(mob.entity())
            .map(|m| m.behaviour.navigation_ticks = ticks)
            .is_some()
    }

    /// The tracking range, in blocks, a mod gave the mob. None for no override and for anything
    /// but a mob.
    pub(super) fn entity_tracking_range(&self, entity: EntityRef) -> Option<f64> {
        self.flag_mob(entity)?.behaviour.tracking_range
    }

    /// Gives the mob its own tracking range in blocks, or (`None`) the type's again. False for a
    /// range that is not finite or is negative, and for anything but a mob.
    pub(super) fn entity_set_tracking_range(
        &mut self,
        entity: EntityRef,
        blocks: Option<f64>,
    ) -> bool {
        if blocks.is_some_and(|b| !range_accepted(b)) {
            return false;
        }
        self.flag_mob_mut(entity)
            .map(|m| m.behaviour.tracking_range = blocks)
            .is_some()
    }

    /// The activation range, in blocks, a mod gave the mob. None for no override and for
    /// anything but a mob.
    pub(super) fn entity_activation_range(&self, entity: EntityRef) -> Option<f64> {
        self.flag_mob(entity)?.behaviour.activation_range
    }

    /// Gives the mob its own activation range in blocks, or (`None`) the setting's again. False
    /// for a range that is not finite or is negative, and for anything but a mob.
    pub(super) fn entity_set_activation_range(
        &mut self,
        entity: EntityRef,
        blocks: Option<f64>,
    ) -> bool {
        if blocks.is_some_and(|b| !range_accepted(b)) {
            return false;
        }
        self.flag_mob_mut(entity)
            .map(|m| m.behaviour.activation_range = blocks)
            .is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::super::native_entity_refs::tests::{bind_local_player, with_game};
    use horizon_client::mobs::{Mob, leash::can_be_leashed};
    use horizon_client::{chunk::Chunk, motion::PlayerMotion};
    use horizon_core::geometry::Vec3;
    use mod_api::{EntityRef, MobRef};
    use std::sync::Arc;

    /// A server level with a stone floor at y 64 over chunk (0, 0) and a player bound as
    /// entity 20.
    fn level(game: &mut super::Game<'_>) {
        game.options.dedicated = Some(Vec::new());
        for (x, z) in (-1..=1).flat_map(|x| (-1..=1).map(move |z| (x, z))) {
            let mut chunk = Chunk::empty(x, z);
            chunk.lit = true;
            game.world.chunks.insert((x, z), Arc::new(chunk));
        }
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        for x in 0..16 {
            for z in 0..16 {
                game.world.set(x, 64, z, stone).unwrap();
            }
        }
        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        bind_local_player(game, 20, 123);
    }

    fn add(game: &mut super::Game<'_>, id: u32, name: &str, at: Vec3) -> MobRef {
        let kind = game.res.mob_types().get(name).unwrap().clone();
        let mut m = Mob::new(id, kind, at, 0.0);
        m.on_ground = true;
        game.mobs.push(m);
        game.mob(game.entity(id).unwrap()).unwrap()
    }

    fn mob<'g>(game: &'g super::Game<'_>, handle: MobRef) -> &'g Mob {
        let id = handle.entity().id();
        game.mobs.iter().find(|m| m.id == id).unwrap()
    }

    fn tick(game: &mut super::Game<'_>, ticks: u32) {
        for _ in 0..ticks {
            game.world.game_time += 1;
            game.tick_mobs().unwrap();
        }
    }

    /// Every switch starts as vanilla has it, reads back what was set, restores vanilla's
    /// with `true` or `None`, and refuses a range that is no number or is negative, a stale
    /// handle and what is no mob (the player).
    #[test]
    #[ignore = "daily"]
    fn the_switches_read_back_and_refuse_what_is_no_mob() {
        with_game(|game| {
            level(game);
            let pig = add(game, 40, "minecraft:pig", Vec3::new(3.5, 65.0, 3.5));
            let e = pig.entity();
            assert_eq!(
                (
                    e.targetable(game),
                    e.leashable(game),
                    pig.navigation_ticks(game)
                ),
                (Some(true), Some(true), Some(false))
            );
            assert_eq!(
                (e.tracking_range(game), e.activation_range(game)),
                (None, None)
            );
            assert!(e.set_targetable(game, false));
            assert!(e.set_leashable(game, false));
            assert!(pig.set_navigation_ticks(game, true));
            assert!(e.set_tracking_range(game, Some(24.0)));
            assert!(e.set_activation_range(game, Some(48.0)));
            assert_eq!(
                (
                    e.targetable(game),
                    e.leashable(game),
                    pig.navigation_ticks(game)
                ),
                (Some(false), Some(false), Some(true))
            );
            assert_eq!(
                (e.tracking_range(game), e.activation_range(game)),
                (Some(24.0), Some(48.0))
            );
            for bad in [-1.0, f64::NAN, f64::INFINITY] {
                assert!(!e.set_tracking_range(game, Some(bad)), "{bad}");
                assert!(!e.set_activation_range(game, Some(bad)), "{bad}");
            }
            assert_eq!(
                e.tracking_range(game),
                Some(24.0),
                "a refusal changes nothing"
            );
            assert!(e.set_targetable(game, true));
            assert!(e.set_leashable(game, true));
            assert!(pig.set_navigation_ticks(game, false));
            assert!(e.set_tracking_range(game, None));
            assert!(e.set_activation_range(game, None));
            assert_eq!(
                (
                    e.targetable(game),
                    e.leashable(game),
                    pig.navigation_ticks(game),
                    e.tracking_range(game),
                    e.activation_range(game)
                ),
                (Some(true), Some(true), Some(false), None, None)
            );
            // Nothing is saved: the flags are not in the mob's tag.
            assert!(mob(game, pig).behaviour == Default::default());

            let player = game.entity(20).unwrap();
            assert_eq!(player.targetable(game), None);
            assert!(!player.set_targetable(game, false));
            assert!(!player.set_leashable(game, false));
            assert!(!player.set_tracking_range(game, Some(8.0)));
            assert!(!player.set_activation_range(game, Some(8.0)));
            let stale = EntityRef::new(game.entity(40).unwrap().epoch(), 999);
            assert_eq!(stale.targetable(game), None);
            assert!(!stale.set_targetable(game, false));
        });
    }

    /// `asValidTarget` through the host: a zombie may target a cow until a mod makes the cow
    /// untargetable, and may again once the mod undoes it.
    #[test]
    #[ignore = "daily"]
    fn an_untargetable_mob_is_not_a_valid_target() {
        use super::super::commands::Target;
        with_game(|game| {
            level(game);
            let cow = add(game, 41, "minecraft:cow", Vec3::new(5.5, 65.0, 3.5));
            add(game, 42, "minecraft:zombie", Vec3::new(3.5, 65.0, 3.5));
            let valid = |game: &super::Game<'_>| {
                let zombie = game.mobs.iter().find(|m| m.id == 42).unwrap().clone();
                game.native_mob_valid_target(&zombie, Target::Mob(41))
            };
            assert!(valid(game));
            assert!(cow.entity().set_targetable(game, false));
            assert!(!valid(game));
            assert!(cow.entity().set_targetable(game, true));
            assert!(valid(game));
        });
    }

    /// A lead a player puts on the mob is refused while a mod says so, and a mod's own
    /// `leash_to` still ties it, as vanilla's `setLeashedTo` does without asking.
    #[test]
    #[ignore = "daily"]
    fn a_refused_lead_is_refused_to_players_but_not_to_a_mods_leash_to() {
        with_game(|game| {
            level(game);
            let cow = add(game, 43, "minecraft:cow", Vec3::new(3.5, 65.0, 3.5));
            assert!(can_be_leashed(mob(game, cow)));
            assert!(cow.entity().set_leashable(game, false));
            assert!(!can_be_leashed(mob(game, cow)));
            let player = game.entity(20).unwrap();
            assert!(cow.entity().leash_to(game, player));
            assert!(mob(game, cow).extra.leash.is_some());
            assert!(cow.entity().set_leashable(game, true));
            assert!(can_be_leashed(mob(game, cow)));
        });
    }

    /// A `NoAI` pig stands still on a path a mod gave it; with its navigation ticking it walks
    /// the path, runs no AI step on the way, and stands again when the switch goes off.
    #[test]
    #[ignore = "daily"]
    fn a_no_ai_mob_walks_a_mods_path_only_while_its_navigation_ticks() {
        with_game(|game| {
            level(game);
            let pig = add(game, 44, "minecraft:pig", Vec3::new(3.5, 65.0, 3.5));
            assert!(pig.set_no_ai(game, true));
            assert!(pig.move_to(game, [12.5, 65.0, 3.5], 1.0));
            tick(game, 30);
            let x = mob(game, pig).position.x;
            assert!((x - 3.5).abs() < 0.05, "NoAI stands: {x}");
            let noticed = mob(game, pig).ai.no_action_time;

            assert!(pig.set_navigation_ticks(game, true));
            tick(game, 30);
            let m = mob(game, pig);
            assert!(m.position.x > 4.0, "walks the path: {}", m.position.x);
            assert_eq!(m.ai.no_action_time, noticed, "no goal or brain step ran");
            assert_eq!(pig.no_ai(game), Some(true), "NoAI is untouched");

            assert!(pig.set_navigation_ticks(game, false));
            tick(game, 5);
            let stopped = mob(game, pig).position.x;
            tick(game, 30);
            assert!(
                (mob(game, pig).position.x - stopped).abs() < 0.3,
                "stands again: {} from {stopped}",
                mob(game, pig).position.x
            );
        });
    }
}
