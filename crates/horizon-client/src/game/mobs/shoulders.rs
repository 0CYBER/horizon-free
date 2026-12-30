//! Parrots on a player's shoulder: a tame parrot lands on its owner
//! (`LandOnOwnersShoulderGoal`), is kept as the player's `ShoulderEntityLeft`
//! or `ShoulderEntityRight`, and flies off again when the player is hurt,
//! falls, swims, flies or sleeps (`ServerPlayer.handleShoulderEntities`).
use super::Game;
use horizon_client::mobs::Species;
use horizon_core::nbt::Tag;
use horizon_core::{geometry::Vec3, random::RandomSource};
use horizon_items::saved_items::drop_undecodable;

const KEYS: [&str; 2] = ["ShoulderEntityLeft", "ShoulderEntityRight"];

/// A shoulder slot holds a parrot when its compound is not empty.
fn occupied(extra: &Tag, key: &str) -> bool {
    matches!(extra.get(key), Some(Tag::Compound(c)) if !c.is_empty())
}

/// `ServerPlayer.extractParrotVariant` for both slots: the variant of the
/// parrot kept there (`Parrot.Variant.byId` clamps the saved `Variant`, 0
/// when absent), `None` for an empty slot or another entity.
pub(super) fn shoulder_variants(extra: Option<&Tag>) -> [Option<i32>; 2] {
    KEYS.map(|key| {
        let parrot = extra?.get(key)?;
        match parrot.get("id") {
            Some(Tag::String(id)) if id.to_string_lossy() == "minecraft:parrot" => {}
            _ => return None,
        }
        Some(match parrot.get("Variant") {
            Some(Tag::Int(v)) => (*v).clamp(0, 4),
            _ => 0,
        })
    })
}

impl Game<'_> {
    /// `ServerPlayer.setEntityOnShoulder` for a parrot that touched its
    /// owner: stored in the first free slot, the parrot gone from the world.
    pub(super) fn parrot_to_shoulder(&mut self, mob: u32) {
        let Some(i) = self
            .mobs
            .iter()
            .position(|m| m.id == mob && m.alive() && !m.removed && m.species() == Species::Parrot)
        else {
            return;
        };
        let Some(p) = self.player.as_ref() else {
            return;
        };
        // The acting player must be the saved owner (`getOwner`).
        if !horizon_client::mobs::tame::owned_by(self.mobs[i].extra.owner, self.acting_uuid()) {
            return;
        }
        if self.riding.is_some()
            || !p.ground.on_ground
            || p.fluids.was_touching_water
            || p.in_powder_snow
            || p.flying
        {
            return;
        }
        let extra = self
            .level
            .player_extra
            .get_or_insert_with(|| Tag::Compound(Default::default()));
        let Some(key) = KEYS.into_iter().find(|k| !occupied(extra, k)) else {
            return;
        };
        let tag = self.mob_tree_nbt(i);
        if let Some(Tag::Compound(map)) = self.level.player_extra.as_mut() {
            map.insert(key.into(), tag);
        }
        let (uuid, now) = (self.acting_uuid(), self.world.game_time);
        self.creatures.shoulder_time.insert(uuid, now);
        self.mobs[i].removed = true;
    }

    /// Respawn the parrots a motion-tick hurt took off: the hurt recorded
    /// `shoulder_removal_pending` on the body (`finish_hurt` for motion
    /// hazards, the starvation hurt in `food_tick`), refused and zeroed
    /// hits included, and the guest tick drains it twice (after the motion
    /// hazards and again after the food tick, which runs after this poll).
    /// The flag is taken first, so a drain never respawns a parrot twice.
    pub(super) fn remove_pending_shoulder_entities(&mut self) {
        let pending = self
            .player
            .as_mut()
            .is_some_and(|p| std::mem::take(&mut p.shoulder_removal_pending));
        if pending {
            self.remove_entities_on_shoulder();
        }
    }

    /// `ServerPlayer.handleShoulderEntities`: the parrots leave the shoulder
    /// of a player who falls, swims, flies, sleeps, is hurt, dying, a
    /// spectator or spinning with a riptide. Vanilla's tick checks only
    /// fall (>0.5)/water/flying/sleeping/powder-snow; hurt removal is
    /// synchronous in `Player.hurtServer` (offset 48): a Game funnel
    /// respawns inside the hit, and a hurt inside the player's own motion
    /// tick records `shoulder_removal_pending` for
    /// `remove_pending_shoulder_entities` this tick — never `hurt_time`,
    /// which a refused or zeroed hit leaves at zero.
    pub(super) fn handle_shoulder_entities(&mut self) {
        self.remove_pending_shoulder_entities();
        self.wake_hurt_sleeper();
        for key in KEYS {
            self.play_shoulder_entity_ambient_sound(key);
        }
        let Some(p) = self.player.as_ref() else {
            return;
        };
        let any = self
            .level
            .player_extra
            .as_ref()
            .is_some_and(|e| KEYS.iter().any(|k| occupied(e, k)));
        if any
            && (p.fall_distance > 0.5
                || p.fluids.was_touching_water
                || p.flying
                || p.spectator
                || p.in_powder_snow
                || p.auto_spin_attack_ticks > 0
                || p.health.dead_or_dying()
                || self.sleeping.is_some())
        {
            self.remove_entities_on_shoulder();
        }
    }

    /// `ServerPlayer.playShoulderEntityAmbientSound`: a parrot that is not
    /// `Silent` chirps or imitates a mob within 20 blocks, one tick in 200
    /// (drawn from the level's random; the player's own is not kept).
    fn play_shoulder_entity_ambient_sound(&mut self, key: &str) {
        let Some(Tag::Compound(tag)) = self.level.player_extra.as_ref().and_then(|e| e.get(key))
        else {
            return;
        };
        let silent = matches!(tag.get(&"Silent".into()), Some(Tag::Byte(b)) if *b != 0);
        let parrot = matches!(
            tag.get(&"id".into()),
            Some(Tag::String(id)) if id.to_string_lossy() == "minecraft:parrot"
        );
        if tag.is_empty() || silent || self.world.random.next_int_bound(200).unwrap_or(1) != 0 {
            return;
        }
        let Some(p) = self.player.as_ref() else {
            return;
        };
        if !parrot {
            return;
        }
        let area = p.bounds().inflate(Vec3::new(20.0, 20.0, 20.0));
        let at = [p.position.x, p.position.y, p.position.z];
        let alive = !p.health.dead_or_dying();
        let nearby: Vec<_> = self
            .mobs
            .iter()
            .filter(|m| m.alive() && !m.removed && m.bounds().intersects(area))
            .map(|m| (m.kind.id.as_str(), m.silent))
            .collect();
        let player_silent = self.player_silent();
        let peaceful = self.ui.difficulty == 0;
        let maps = self.world_tables.as_ref().map_or_else(
            || horizon_client::neoforge_mob_maps::NeoForgeMobMaps::vanilla().as_ref(),
            |tables| tables.data_maps.mob_maps.as_ref(),
        );
        if let Some((sound, volume, pitch)) = horizon_client::mobs::parrot::shoulder_sound(
            maps,
            &mut self.world.random,
            alive,
            player_silent,
            peaceful,
            &nearby,
        ) {
            let sound = horizon_client::mobs::entity_sounds::full_id(sound);
            self.audio.play(&sound, Some(at), volume, pitch);
        }
    }

    /// `ServerPlayer.removeEntitiesOnShoulder` (not within a second of the
    /// landing) and `respawnEntityOnShoulder`: the parrots come back at the
    /// player, still owned by them.
    pub(in crate::game) fn remove_entities_on_shoulder(&mut self) {
        let (uuid, now) = (self.acting_uuid(), self.world.game_time);
        // Vanilla skips while `timeEntitySatOnShoulder + 20 >= gameTime`;
        // the field defaults to 0 for a parrot loaded with the player.
        if self
            .creatures
            .shoulder_time
            .get(&uuid)
            .copied()
            .unwrap_or_default()
            + 20
            >= now
        {
            return;
        }
        let Some(p) = self.player.as_ref().map(|p| p.position) else {
            return;
        };
        let Some(Tag::Compound(map)) = self.level.player_extra.as_mut() else {
            return;
        };
        let tags: Vec<Tag> = KEYS
            .iter()
            .filter_map(|k| map.remove(&(*k).into()))
            .collect();
        let pos = [p.x, p.y + f64::from(0.7_f32), p.z];
        for mut tag in tags {
            let Tag::Compound(c) = &mut tag else {
                continue;
            };
            if c.is_empty() {
                continue;
            }
            c.insert(
                "Pos".into(),
                Tag::List(pos.iter().map(|v| Tag::Double(v.to_bits())).collect()),
            );
            c.insert("Owner".into(), Tag::IntArray(uuid.to_vec()));
            drop_undecodable(&mut tag, &self.items().component_registry);
            self.load_mob(tag, None);
        }
    }
}

#[cfg(test)]
mod variant_tests {
    use super::*;
    #[test]
    fn shoulder_slots_hold_parrots_by_variant() {
        let parrot = |variant: Option<i32>, id: &str| {
            let mut entries = vec![("id", Tag::String(id.into()))];
            if let Some(v) = variant {
                entries.push(("Variant", Tag::Int(v)));
            }
            Tag::compound(entries)
        };
        let extra = Tag::compound([
            ("ShoulderEntityLeft", parrot(Some(9), "minecraft:parrot")),
            ("ShoulderEntityRight", parrot(None, "minecraft:parrot")),
        ]);
        // Variant.byId clamps; a parrot saved without one is the first.
        assert_eq!(shoulder_variants(Some(&extra)), [Some(4), Some(0)]);
        let other = Tag::compound([("ShoulderEntityRight", parrot(Some(1), "minecraft:cat"))]);
        assert_eq!(shoulder_variants(Some(&other)), [None, None]);
        assert_eq!(shoulder_variants(None), [None, None]);
    }
}

#[cfg(test)]
mod mod_parrot_tests {
    use super::*;
    use horizon_client::mobs::Mob;
    use horizon_client::motion::PlayerMotion;
    use std::sync::Arc;

    /// A parrot lands on its owner's shoulder by its class, saved there as
    /// itself, so a content mod's parrot type (arismoko/horizon#4031) does too, under its own
    /// id: it comes back off through the same load as any saved mob, which
    /// `a_mod_tameable_type_saves_and_loads_its_owner` covers for mod types
    /// (this game's resources have none). Only the vanilla parrot gets a
    /// shoulder variant, as `ServerPlayer.extractParrotVariant` reads only that
    /// id: a mod draws its own parrot there.
    #[test]
    #[ignore = "daily"]
    fn a_mod_parrot_type_rides_a_shoulder_as_itself() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let owner = [1, 2, 3, 4];
            game.level.player_uuid = Some(owner);
            let mut player = PlayerMotion::new(game.motion, Vec3::new(0.5, 100.0, 0.5)).unwrap();
            player.ground.on_ground = true;
            game.player = Some(player);
            let parrot = game
                .res
                .mob_types()
                .get("minecraft:parrot")
                .cloned()
                .unwrap();
            let mut macaw = (*parrot).clone();
            macaw.id = "ruby:macaw".into();
            for (n, (kind, variant)) in [(parrot, Some(0)), (Arc::new(macaw), None)]
                .into_iter()
                .enumerate()
            {
                let id = kind.id.clone();
                let mob = 9 + n as u32;
                let mut bird = Mob::new(mob, kind, Vec3::new(0.5, 100.0, 0.5), 0.0);
                bird.extra.tame = true;
                bird.extra.owner = Some(owner);
                game.mobs.push(bird);
                game.parrot_to_shoulder(mob);
                let extra = game.level.player_extra.as_ref();
                let left = extra.and_then(|e| e.get("ShoulderEntityLeft"));
                assert_eq!(
                    left.and_then(|t| t.get("id")).cloned(),
                    Some(Tag::String(id.as_str().into())),
                    "{id} is saved on the shoulder as itself"
                );
                assert_eq!(shoulder_variants(extra), [variant, None], "{id}");
                game.world.game_time += 40;
                game.remove_entities_on_shoulder();
                if variant.is_some() {
                    let back = game
                        .mobs
                        .iter()
                        .find(|m| !m.removed && m.kind.id == id)
                        .expect("it comes back off the shoulder");
                    assert_eq!(
                        (back.species(), back.extra.owner),
                        (Species::Parrot, Some(owner)),
                        "{id}"
                    );
                }
                game.level.player_extra = None;
                game.mobs.clear();
            }
        });
    }

    /// `ServerPlayer.setGameMode(SPECTATOR)`: the local player switching to
    /// spectator puts its shoulder parrot back in the world at once, as the
    /// guest tick's `handle_shoulder_entities` does for a guest.
    #[test]
    #[ignore = "daily"]
    fn switching_to_spectator_puts_the_shoulder_parrot_back_in_the_world() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let owner = [1, 2, 3, 4];
            game.level.player_uuid = Some(owner);
            let mut player = PlayerMotion::new(game.motion, Vec3::new(0.5, 100.0, 0.5)).unwrap();
            player.ground.on_ground = true;
            game.player = Some(player);
            let parrot = game
                .res
                .mob_types()
                .get("minecraft:parrot")
                .cloned()
                .unwrap();
            let mut bird = Mob::new(9, parrot, Vec3::new(0.5, 100.0, 0.5), 0.0);
            bird.extra.tame = true;
            bird.extra.owner = Some(owner);
            game.mobs.push(bird);
            game.parrot_to_shoulder(9);
            assert!(
                game.level
                    .player_extra
                    .as_ref()
                    .is_some_and(|e| occupied(e, "ShoulderEntityLeft")),
                "the parrot rides the shoulder"
            );
            // Past the second `removeEntitiesOnShoulder` waits after a landing.
            game.world.game_time += 40;
            game.set_mode(horizon_client::command::args::GameMode::Spectator);
            assert!(
                !game
                    .level
                    .player_extra
                    .as_ref()
                    .is_some_and(|e| occupied(e, "ShoulderEntityLeft")),
                "the shoulder slot is empty"
            );
            let back = game
                .mobs
                .iter()
                .find(|m| !m.removed && m.kind.id == "minecraft:parrot")
                .expect("the parrot is back in the world");
            assert_eq!(
                (back.species(), back.extra.owner),
                (Species::Parrot, Some(owner))
            );
        });
    }

    /// A mob from a shoulder or a spawner reads its items as any loaded entity does: a spawn
    /// egg's old `id` is no entity type, so the egg loses it.
    #[test]
    #[ignore = "daily"]
    fn shoulder_and_spawner_mobs_drop_undecodable_items() {
        use crate::game::{commands::Target, spawner::Planned};
        crate::game::native_entity_refs::tests::with_game(|game| {
            let record = |kind: &str, components: &str| {
                horizon_core::nbt::parse_snbt(&format!(
                    r#"{{id:"minecraft:{kind}",Pos:[0.5d,100.0d,0.5d],equipment:{{head:{{id:"minecraft:bat_spawn_egg",count:3{components}}}}}}}"#
                ))
                .unwrap()
                .0
            };
            let old = r#",components:{"minecraft:entity_data":{id:"Bat"}}"#;
            game.level.player_uuid = Some([1, 2, 3, 4]);
            let at = Vec3::new(0.5, 100.0, 0.5);
            game.player = Some(PlayerMotion::new(game.motion, at).unwrap());
            game.level.player_extra = Some(Tag::compound([(KEYS[0], record("parrot", old))]));
            game.world.game_time += 40;
            game.remove_entities_on_shoulder();
            let zombie = Planned::Loaded(record("zombie", old), None, u32::MAX);
            game.add_planned(vec![zombie], Vec::new(), Vec::new());
            let ids: Vec<_> = game
                .mobs
                .iter()
                .map(|m| (m.id, m.kind.id.clone()))
                .collect();
            assert_eq!(ids.len(), 2, "both load");
            for (id, kind) in ids {
                let saved = game.command_target_nbt(Target::Mob(id)).unwrap();
                let want = record("zombie", "");
                assert_eq!(saved.get("equipment"), want.get("equipment"), "{kind}");
            }
        });
    }

    /// `ServerPlayer.removeEntitiesOnShoulder`: within 20 ticks of the
    /// landing the switch to spectator leaves the shoulder slot untouched
    /// and no parrot reappears in the world.
    #[test]
    #[ignore = "daily"]
    fn switching_to_spectator_within_twenty_ticks_keeps_the_shoulder_parrot() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let owner = [1, 2, 3, 4];
            game.level.player_uuid = Some(owner);
            let mut player = PlayerMotion::new(game.motion, Vec3::new(0.5, 100.0, 0.5)).unwrap();
            player.ground.on_ground = true;
            game.player = Some(player);
            let parrot = game
                .res
                .mob_types()
                .get("minecraft:parrot")
                .cloned()
                .unwrap();
            let mut bird = Mob::new(9, parrot, Vec3::new(0.5, 100.0, 0.5), 0.0);
            bird.extra.tame = true;
            bird.extra.owner = Some(owner);
            game.mobs.push(bird);
            game.parrot_to_shoulder(9);
            assert!(
                game.level
                    .player_extra
                    .as_ref()
                    .is_some_and(|e| occupied(e, "ShoulderEntityLeft")),
                "the parrot rides the shoulder"
            );
            game.set_mode(horizon_client::command::args::GameMode::Spectator);
            assert!(
                game.level
                    .player_extra
                    .as_ref()
                    .is_some_and(|e| occupied(e, "ShoulderEntityLeft")),
                "the shoulder slot still holds the parrot"
            );
            assert!(
                !game
                    .mobs
                    .iter()
                    .any(|m| !m.removed && m.kind.id == "minecraft:parrot"),
                "no parrot is back in the world"
            );
        });
    }

    /// `Parrot.imitateNearbyMobs` reads the player's own `Silent` flag: a
    /// Silent-flagged owner hears only the ambient chirp, never an imitation,
    /// from the parrot on their shoulder.
    #[test]
    #[ignore = "daily"]
    fn a_silent_players_shoulder_parrot_does_not_imitate() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 100.0, 0.5)).unwrap());
            game.ui.difficulty = 0;
            // A seed whose one-in-200 gate and imitation coin both win.
            let seed = (0..100_000_i64)
                .find(|&seed| {
                    let mut probe = horizon_core::random::LegacyRandom::new(seed);
                    probe.next_int_bound(200) == Ok(0) && probe.next_int_bound(2) == Ok(0)
                })
                .expect("a winning seed");
            let zombie = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .cloned()
                .expect("the zombie type");
            game.mobs
                .push(Mob::new(41, zombie, Vec3::new(0.5, 100.0, 0.5), 0.0));
            let parrot = Tag::compound([("id", Tag::String("minecraft:parrot".into()))]);
            for (silent, expected) in [
                (false, "minecraft:entity.parrot.imitate.zombie"),
                (true, "minecraft:entity.parrot.ambient"),
            ] {
                let mut extra = Tag::compound([("ShoulderEntityLeft", parrot.clone())]);
                if silent && let Tag::Compound(map) = &mut extra {
                    map.insert("Silent".into(), Tag::Byte(1));
                }
                game.level.player_extra = Some(extra);
                game.world.random.set_seed(seed);
                game.audio.capture = Some(Vec::new());
                game.handle_shoulder_entities();
                let captured = game.audio.capture.take().unwrap();
                assert_eq!(captured.len(), 1, "silent={silent}: {captured:?}");
                assert_eq!(captured[0].event, expected, "silent={silent}");
            }
        });
    }

    fn seat_parrot(game: &mut Game<'_>, uuid: [i32; 4], sat_time: i64) {
        let parrot = Tag::compound([("id", Tag::String("minecraft:parrot".into()))]);
        game.level.player_extra = Some(Tag::compound([("ShoulderEntityLeft", parrot)]));
        game.creatures.shoulder_time.insert(uuid, sat_time);
    }

    fn hurt_setup(game: &mut Game<'_>, sat_time: i64) -> [i32; 4] {
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 100.0, 0.5)).unwrap());
        crate::game::native_entity_refs::tests::bind_local_player(game, 7, 7);
        game.set_game_mode(horizon_client::command::args::GameMode::Survival);
        game.world.game_time = 100;
        let uuid = horizon_client::lan::playerdata::uuid_ints(7);
        seat_parrot(game, uuid, sat_time);
        uuid
    }

    fn parrot_mobs<'a>(game: &'a Game<'_>) -> Vec<&'a Mob> {
        game.mobs
            .iter()
            .filter(|m| !m.removed && m.species() == Species::Parrot)
            .collect()
    }

    fn parrot_on_shoulder(game: &Game<'_>) -> bool {
        game.level
            .player_extra
            .as_ref()
            .and_then(|e| e.get("ShoulderEntityLeft"))
            .is_some_and(|t| matches!(t, Tag::Compound(c) if !c.is_empty()))
    }

    /// `Player.hurtServer` removes the shoulder parrots synchronously at
    /// offset 48: a normal damaging hit has the parrot back in the world by
    /// the time the hit returns, with no shoulder tick in between.
    #[test]
    #[ignore = "daily"]
    fn a_normal_hit_takes_the_shoulder_parrot_off_inside_the_hit() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let owner = hurt_setup(game, 0);
            assert!(game.hurt_player_from(2.0, None, "minecraft:generic", Some(None), false));
            assert!(
                !parrot_on_shoulder(game),
                "the slot is cleared inside the hit"
            );
            let back = parrot_mobs(game);
            assert_eq!(back.len(), 1, "the parrot is back in the world at once");
            assert_eq!(
                back[0].extra.owner,
                Some(owner),
                "still owned by the player"
            );
        });
    }

    /// Difficulty scaling runs after offset 48: a peaceful hit scaled to
    /// zero damage still takes the parrot off, though no damage lands.
    #[test]
    #[ignore = "daily"]
    fn a_peaceful_hit_scaled_to_zero_still_takes_the_shoulder_parrot_off() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            hurt_setup(game, 0);
            // A mob attack scales with the difficulty in peaceful.
            let zombie = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .cloned()
                .expect("the zombie type");
            game.mobs
                .push(Mob::new(41, zombie, Vec3::new(0.5, 100.0, 0.5), 0.0));
            game.world.health_rules.difficulty = horizon_world::food::Difficulty::Peaceful;
            assert!(!game.hurt_player_from(
                2.0,
                None,
                "minecraft:mob_attack",
                Some(Some(41)),
                false
            ));
            assert_eq!(game.player.as_ref().unwrap().health.health(), 20.0);
            assert!(
                !parrot_on_shoulder(game),
                "the slot is cleared inside the hit"
            );
            assert_eq!(
                parrot_mobs(game).len(),
                1,
                "the parrot is back in the world"
            );
        });
    }

    /// `super.hurtServer` runs after offset 48: a hit the hurt cooldown
    /// refuses still takes the parrot off.
    #[test]
    #[ignore = "daily"]
    fn a_hit_refused_by_the_hurt_cooldown_still_takes_the_shoulder_parrot_off() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let owner = hurt_setup(game, 0);
            assert!(game.hurt_player_from(2.0, None, "minecraft:generic", Some(None), false));
            assert_eq!(parrot_mobs(game).len(), 1);
            // A fresh parrot on the shoulder, still inside the first hit's
            // cooldown: the weaker second hit is refused outright.
            seat_parrot(game, owner, 0);
            let health = game.player.as_ref().unwrap().health.health();
            assert!(!game.hurt_player_from(1.0, None, "minecraft:generic", Some(None), false));
            assert_eq!(game.player.as_ref().unwrap().health.health(), health);
            assert!(
                !parrot_on_shoulder(game),
                "the slot is cleared inside the hit"
            );
            assert_eq!(parrot_mobs(game).len(), 2, "the second parrot is back too");
        });
    }

    /// Within twenty ticks of landing (`satTime + 20 >= gameTime`) the
    /// removal is skipped, though the hit itself lands.
    #[test]
    #[ignore = "daily"]
    fn a_hit_within_twenty_ticks_of_landing_keeps_the_shoulder_parrot() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            hurt_setup(game, 100);
            assert!(game.hurt_player_from(2.0, None, "minecraft:generic", Some(None), false));
            assert!(
                parrot_on_shoulder(game),
                "the parrot stays within the grace"
            );
            assert!(parrot_mobs(game).is_empty(), "nothing respawned");
        });
    }

    /// A hurt inside the player's own tick (`PlayerMotion::hurt`, the funnel
    /// every motion hazard — lava, fire, freeze, the void — hurting through),
    /// for tests.
    fn motion_hurt(game: &mut Game<'_>, amount: f32) -> bool {
        let rules = game.world.health_rules;
        let id = game
            .health_resources
            .damage
            .id("minecraft:generic")
            .unwrap();
        let level = crate::game::entity::damage_level_of!(game);
        game.player
            .as_mut()
            .unwrap()
            .hurt(level, &game.health_resources, rules, id, amount)
            .unwrap()
    }

    /// Starvation hurts in the food tick, after the tick's shoulder poll:
    /// the hurt records the removal on the body, and the drain the guest
    /// tick runs after its food tick takes the parrot off the same tick
    /// it lands in — once, however often it runs.
    #[test]
    #[ignore = "daily"]
    fn starvation_damage_takes_the_shoulder_parrot_off_the_same_tick_it_lands() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let owner = hurt_setup(game, 0);
            {
                let player = game.player.as_mut().unwrap();
                player.health.food.food = 0;
                player.health.food.saturation = 0.0;
                player.health.food.exhaustion = 5.0;
                player.health.food.timer = 79;
            }
            let rules = game.world.health_rules;
            let player = game.player.as_mut().unwrap();
            player
                .food_tick(
                    &game.loop_context,
                    crate::game::entity::damage_level_of!(game),
                    &game.health_resources,
                    rules,
                )
                .unwrap();
            assert_eq!(player.health.health(), 19.0, "the starvation hurt landed");
            assert!(player.shoulder_removal_pending, "recorded at the hurt");
            assert!(parrot_on_shoulder(game), "until this tick's drain");
            game.remove_pending_shoulder_entities();
            assert!(!parrot_on_shoulder(game), "off the same tick, no lag");
            let back = parrot_mobs(game);
            assert_eq!(back.len(), 1, "the parrot is back in the world");
            assert_eq!(
                back[0].extra.owner,
                Some(owner),
                "still owned by the player"
            );
            game.remove_pending_shoulder_entities();
            assert_eq!(
                parrot_mobs(game).len(),
                1,
                "a second drain respawns nothing"
            );
        });
    }

    /// A motion-tick hit zeroed by its amount still reaches offset 48 and
    /// returns refused after it: with `hurt_time` already run out, the
    /// recorded removal — not the old `hurt_time` poll — takes the fresh
    /// parrot off.
    #[test]
    #[ignore = "daily"]
    fn a_motion_tick_hit_zeroed_by_its_amount_still_takes_the_parrot_off() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let owner = hurt_setup(game, 0);
            assert!(motion_hurt(game, 4.0), "the first motion hurt lands");
            assert!(game.player.as_ref().unwrap().shoulder_removal_pending);
            game.remove_pending_shoulder_entities();
            assert_eq!(parrot_mobs(game).len(), 1);
            // Let hurtTime run out, so only the recorded removal can act.
            for _ in 0..10 {
                game.player.as_mut().unwrap().health.advance_clock();
            }
            assert_eq!(game.player.as_ref().unwrap().health.hurt.hurt_time, 0);
            seat_parrot(game, owner, 0);
            let health = game.player.as_ref().unwrap().health.health();
            assert!(!motion_hurt(game, 0.0), "the zeroed hit lands nothing");
            assert_eq!(game.player.as_ref().unwrap().health.health(), health);
            assert!(
                game.player.as_ref().unwrap().shoulder_removal_pending,
                "recorded though zeroed"
            );
            game.remove_pending_shoulder_entities();
            assert!(!parrot_on_shoulder(game), "the slot is cleared");
            assert_eq!(parrot_mobs(game).len(), 2, "the fresh parrot is back too");
            game.remove_pending_shoulder_entities();
            assert_eq!(parrot_mobs(game).len(), 2, "never respawned twice");
        });
    }

    /// Vanilla's shoulder tick never reads `hurtTime`: left over from a hit
    /// that already took its parrot off, it must not take a parrot that
    /// landed afterwards.
    #[test]
    #[ignore = "daily"]
    fn hurt_time_alone_leaves_the_shoulder_parrot_on() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            hurt_setup(game, 0);
            game.player.as_mut().unwrap().health.hurt.hurt_time = 5;
            game.handle_shoulder_entities();
            assert!(parrot_on_shoulder(game), "the parrot stays");
            assert!(parrot_mobs(game).is_empty(), "nothing respawned");
        });
    }
}
