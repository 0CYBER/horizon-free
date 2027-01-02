//! What a converted mob carries over that lives outside `Mob`: its tags, its custom data, its team
//! and its mods' attachments (`Mob.convertTo`).
use super::*;

impl Game<'_> {
    /// Transfer the entity-owned state that is stored outside `Mob`.
    pub(in crate::game) fn transfer_conversion_identity(&mut self, from: u32, to: u32) {
        // The exact player credit is the converted mob's own: it lives in
        // the game layer keyed by the old mob's id, so it moves to the new
        // one (the copied `last_hurt_by_player_ref` already names the same
        // player; the map entry is what kill credit and the save read).
        if let Some(credit) = self.last_hurt_by_player.remove(&from) {
            self.last_hurt_by_player.insert(to, credit);
        }
        self.copy_conversion_tags(from, to);
        if let Some(team) = self.conversion_team(from) {
            self.join_conversion_team(to, &team);
            self.leave_conversion_team(from, &team);
        }
        // Cooldown only copied here: `convert_to` removes the source entry
        // once the replacement's join has succeeded, so a rejected join
        // leaves the surviving mob's cooldown in place.
        self.copy_portal_cooldown(from, to);
    }
    /// `ConversionType.convertCommon`: `from`'s command tags (`entityTags`).
    pub(super) fn copy_conversion_tags(&mut self, from: u32, to: u32) {
        use crate::game::commands::Target;

        let tags = self.tags_of(Target::Mob(from));
        if !tags.is_empty() {
            self.set_entity_tags(Target::Mob(to), &tags);
        }
    }
    /// `ConversionType.convertCommon`: `from`'s `CUSTOM_DATA` component. Call it before
    /// `to` joins, so a join listener sees the data and its own write comes last.
    pub(in crate::game) fn copy_conversion_data(&mut self, from: u32, to: u32) {
        use horizon_core::nbt::Tag;

        let data = self.persist.raw.get(&from).and_then(|raw| raw.get("data"));
        let Some(data @ Tag::Compound(fields)) = data else {
            return;
        };
        if fields.is_empty() {
            return;
        }
        let data = data.clone();
        if let Tag::Compound(raw) = self
            .persist
            .raw
            .entry(to)
            .or_insert_with(|| Tag::Compound(Default::default()))
        {
            raw.insert("data".into(), data);
        }
        // The same data as it was saved, for the next save.
        if let Some(saved) = self.persist.custom.get(&from).cloned() {
            self.persist.custom.insert(to, saved);
        }
    }
    /// The scoreboard team `from` belongs to, if any: what `Mob.convertTo`
    /// passes on to the mob that replaces it.
    pub(in crate::game) fn conversion_team(&mut self, from: u32) -> Option<String> {
        use horizon_client::save::uuid_text;

        self.load_scoreboard();
        let old_name = uuid_text(self.uuid_for(from));
        self.score
            .board
            .players_team(&old_name)
            .map(|t| t.name.clone())
    }
    /// `Scoreboard.addPlayerToTeam` for the converted mob `to`.
    pub(in crate::game) fn join_conversion_team(&mut self, to: u32, team: &str) {
        use horizon_client::save::uuid_text;

        let new_name = uuid_text(self.uuid_for(to));
        self.score.board.add_to_team(&new_name, team);
    }
    /// `Scoreboard.removePlayerFromTeam` for the replaced mob, only while it
    /// is still on `team`.
    pub(in crate::game) fn leave_conversion_team(&mut self, from: u32, team: &str) {
        use horizon_client::save::uuid_text;

        let old_name = uuid_text(self.uuid_for(from));
        if self
            .score
            .board
            .players_team(&old_name)
            .is_some_and(|t| t.name == team)
        {
            self.score.board.remove_from_team(&old_name);
        }
    }
    /// `ConversionType.convertCommon`: `to.setPortalCooldown(from.
    /// getPortalCooldown())`. The cooldown lives in the level's portal state
    /// keyed by entity id, not on the mob. Only the cooldown crosses (a fresh
    /// vanilla entity has no portal process); the caller drops the old entry
    /// once the replacement has joined.
    pub(super) fn copy_portal_cooldown(&mut self, from: u32, to: u32) {
        horizon_client::nether_portal::copy_portal_cooldown(
            &mut self.portals.level.entities,
            from,
            to,
        );
    }
    /// `IEntityExtension.copyAttachmentsFrom(from, false)` (NeoForge's conversion copy): every
    /// attachment of the old mob with a codec, a mod's that isn't loaded included, goes to the
    /// new mob of type `kind` through its saved form, over what the new mob's construction
    /// gave it. A value without a codec stays behind. The copy is not synced on its own: the new
    /// mob's spawn carries its synced values. A mob with no attachments costs one lookup.
    pub(in crate::game) fn copy_conversion_attachments(&mut self, from: u32, to: u32, kind: &str) {
        let Some(saved) = self.entity_attachments.get(&from).map(|map| map.to_nbt()) else {
            return;
        };
        if saved.is_empty() {
            return;
        }
        // The new mob is constructed (`EntityConstructing`) before the copy, as `convertTo`
        // builds it before `copyAttachmentsFrom`, so the copy wins key by key.
        self.initialize_entity(mod_api::Holder::Entity(to), kind);
        self.entity_attachments
            .entry(to)
            .or_default()
            .read_saved_over(saved);
        // `read_saved_over` does not bind: a replacement made after its join
        // (infection and cure) has no bound map yet, so attachment queries
        // would omit the copied values until a mod stores one. Bind here as
        // `construct_joining` does for constructor writes (`convert_to` binds
        // again at its join, which the already-bound check skips).
        if self
            .entity_attachments
            .get(&to)
            .is_some_and(|map| map.has_index_entries())
            && let Err(error) = self.bind_resident_entity_attachments(to)
        {
            log::warn!("copied attachment binding failed for entity {to}: {error:?}");
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::game::native_entity_refs::tests::with_game;
    use horizon_client::mobs::{Mob, conversion::Params};
    use horizon_core::{geometry::Vec3, nbt::Tag};
    use horizon_mod_runtime::attachments::{AttachmentCodec, AttachmentError};
    use mod_api::{AttachmentType, Holder};

    static MARK: AttachmentType<i32> = AttachmentType {
        namespace: "conversion_test",
        name: "mark",
        default: || 0,
        codec: Some(AttachmentCodec {
            encode: |n| Ok([("n".into(), Tag::Int(*n))].into()),
            decode: |tag| match tag.get(&"n".into()) {
                Some(Tag::Int(n)) => Ok(*n),
                _ => Err(AttachmentError::Decode),
            },
        }),
        copy_on_death: false,
        sync: false,
    };
    static LOOSE: AttachmentType<i32> = AttachmentType {
        namespace: "conversion_test",
        name: "loose",
        default: || 0,
        codec: None,
        copy_on_death: false,
        sync: false,
    };

    /// A villager struck into a witch keeps the attachment that has a codec and leaves the
    /// one without behind (`copyAttachmentsFrom(villager, false)`).
    #[test]
    #[ignore = "daily"]
    fn a_converted_mob_keeps_its_serializable_attachments() {
        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            let kind = game
                .res
                .mob_types()
                .get("minecraft:villager")
                .unwrap()
                .clone();
            let villager = Mob::new(500, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            game.mobs.push(villager.clone());
            MARK.set(game, Holder::Entity(500), 7).unwrap();
            LOOSE.set(game, Holder::Entity(500), 3).unwrap();
            let params = Params {
                keep_equipment: false,
                preserve_can_pick_up_loot: false,
            };
            let witch = game
                .convert_to(&villager, "minecraft:witch", params, false, |_, _| {})
                .unwrap();
            assert_eq!(MARK.get_existing(game, Holder::Entity(witch)), Ok(Some(7)));
            assert_eq!(LOOSE.get_existing(game, Holder::Entity(witch)), Ok(None));
        });
    }

    /// `ConversionType.convertCommon` copies the portal cooldown
    /// (`to.setPortalCooldown(from.getPortalCooldown())`): the witch that
    /// replaces the villager stays out of portals for the villager's
    /// remaining cooldown, with no portal process of its own.
    #[test]
    #[ignore = "daily"]
    fn a_converted_mob_keeps_its_portal_cooldown() {
        use horizon_client::nether_portal::{PortalState, Process};
        use horizon_core::position::BlockPos;

        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            let kind = game
                .res
                .mob_types()
                .get("minecraft:villager")
                .unwrap()
                .clone();
            let villager = Mob::new(500, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            game.mobs.push(villager.clone());
            game.portals.level.entities.insert(
                500,
                PortalState {
                    cooldown: 137,
                    process: Some(Process {
                        entry: BlockPos::new(0, 64, 0),
                        time: 3,
                        inside: true,
                    }),
                },
            );
            let witch = game
                .convert_to(&villager, "minecraft:witch", Params::NONE, false, |_, _| {})
                .unwrap();
            let state = game
                .portals
                .level
                .entities
                .get(&witch)
                .expect("the witch's portal state");
            assert_eq!(state.cooldown, 137, "the cooldown crosses the conversion");
            assert!(state.process.is_none(), "no portal process crosses with it");
            assert!(
                !game.portals.level.entities.contains_key(&500),
                "the old mob's entry moved"
            );
        });
    }

    /// A converted mob keeps the exact player credit recorded against the
    /// old mob's id: the entry moves to the new id, so its saved
    /// `last_hurt_by_player` and its kill credit name the player that hit it.
    #[test]
    #[ignore = "daily"]
    fn a_converted_mob_keeps_its_player_credit() {
        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            let kind = game
                .res
                .mob_types()
                .get("minecraft:villager")
                .unwrap()
                .clone();
            let villager = Mob::new(500, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            game.mobs.push(villager.clone());
            let credit = crate::game::combat::PlayerCredit(99);
            game.last_hurt_by_player.insert(500, credit);
            let params = Params {
                keep_equipment: false,
                preserve_can_pick_up_loot: false,
            };
            let witch = game
                .convert_to(&villager, "minecraft:witch", params, false, |_, _| {})
                .unwrap();
            assert_eq!(game.last_hurt_by_player.get(&witch), Some(&credit));
            assert!(
                !game.last_hurt_by_player.contains_key(&500),
                "moved, not copied"
            );
        });
    }

    /// `Zombie.killedEntity` converts through `Mob.convertTo`: the zombie
    /// villager that rises keeps the villager's portal cooldown.
    #[test]
    #[ignore = "daily"]
    fn an_infected_villager_keeps_its_portal_cooldown() {
        use horizon_client::mobs::Species;
        use horizon_client::nether_portal::PortalState;
        use horizon_world::food::Difficulty;

        with_game(|game| {
            game.world.health_rules.difficulty = Difficulty::Hard;
            let at = Vec3::new(0.5, 64.0, 0.5);
            let zombie_kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            let villager_kind = game
                .res
                .mob_types()
                .get("minecraft:villager")
                .unwrap()
                .clone();
            game.mobs.push(Mob::new(500, zombie_kind, at, 0.0));
            let mut victim = Mob::new(501, villager_kind, at, 0.0);
            victim.health = 0.0;
            game.mobs.push(victim);
            game.next_entity = 501;
            game.portals.level.entities.insert(
                501,
                PortalState {
                    cooldown: 42,
                    process: None,
                },
            );
            game.zombie_killed(500, 501);
            let id = game
                .mobs
                .iter()
                .find(|m| m.species() == Species::ZombieVillager && !m.removed)
                .expect("the zombie villager rose")
                .id;
            assert_eq!(
                game.portals.level.entities.get(&id).map(|s| s.cooldown),
                Some(42),
                "the zombie villager keeps the cooldown"
            );
            assert!(
                !game.portals.level.entities.contains_key(&501),
                "the villager's entry moved"
            );
        });
    }

    /// `Zombie.killedEntity` converts through `Mob.convertTo`, so the zombie
    /// villager that rises keeps the villager's scoreboard team (and the
    /// villager's entry leaves it), its tags and its codec attachments.
    #[test]
    #[ignore = "daily"]
    fn an_infected_villager_keeps_its_team() {
        use horizon_client::{mobs::Species, save::uuid_text};
        use horizon_world::food::Difficulty;

        with_game(|game| {
            game.world.health_rules.difficulty = Difficulty::Hard;
            let at = Vec3::new(0.5, 64.0, 0.5);
            let zombie_kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            let villager_kind = game
                .res
                .mob_types()
                .get("minecraft:villager")
                .unwrap()
                .clone();
            game.mobs.push(Mob::new(500, zombie_kind, at, 0.0));
            let mut victim = Mob::new(501, villager_kind, at, 0.0);
            victim.health = 0.0;
            game.mobs.push(victim);
            game.next_entity = 501;
            game.load_scoreboard();
            game.score.board.add_team("test");
            let old = uuid_text(game.uuid_for(501));
            game.score.board.add_to_team(&old, "test");
            game.set_entity_tags(
                crate::game::commands::Target::Mob(501),
                &["converted".to_string()],
            );
            MARK.set(game, Holder::Entity(501), 7).unwrap();
            game.zombie_killed(500, 501);
            let id = game
                .mobs
                .iter()
                .find(|m| m.species() == Species::ZombieVillager && !m.removed)
                .expect("the zombie villager rose")
                .id;
            let new = uuid_text(game.uuid_for(id));
            assert_eq!(game.score.board.players_team(&new).unwrap().name, "test");
            assert!(game.score.board.players_team(&old).is_none());
            assert_eq!(
                game.tags_of(crate::game::commands::Target::Mob(id)),
                vec!["converted".to_string()],
                "the zombie villager keeps the villager's tags"
            );
            assert_eq!(
                MARK.get_existing(game, Holder::Entity(id)),
                Ok(Some(7)),
                "the copied attachment is queryable on the zombie villager"
            );
        });
    }

    /// `ZombieVillager.finishConversion` converts through `Mob.convertTo`,
    /// so the cured villager keeps the zombie villager's scoreboard team, its
    /// tags and its codec attachments.
    #[test]
    #[ignore = "daily"]
    fn a_cured_villager_keeps_its_team() {
        use horizon_client::{
            mobs::{Species, villager, zombie_villager::Cure},
            save::uuid_text,
        };

        with_game(|game| {
            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie_villager")
                .unwrap()
                .clone();
            let mut zv = Mob::new(502, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            villager::ext_mut(&mut zv).cure = Some(Cure {
                time: 3,
                starter: None,
            });
            game.mobs.push(zv);
            game.next_entity = 502;
            game.load_scoreboard();
            game.score.board.add_team("test");
            let old = uuid_text(game.uuid_for(502));
            game.score.board.add_to_team(&old, "test");
            game.set_entity_tags(
                crate::game::commands::Target::Mob(502),
                &["converted".to_string()],
            );
            let data = Tag::compound([("quest", Tag::Int(4))]);
            if let Some(Tag::Compound(raw)) = game.persist.raw.get_mut(&502) {
                raw.insert("data".into(), data.clone());
            }
            MARK.set(game, Holder::Entity(502), 9).unwrap();
            game.cure_zombie_villager(502);
            let id = game
                .mobs
                .iter()
                .find(|m| m.species() == Species::Villager && !m.removed)
                .expect("the villager was cured")
                .id;
            let new = uuid_text(game.uuid_for(id));
            assert_eq!(game.score.board.players_team(&new).unwrap().name, "test");
            assert!(game.score.board.players_team(&old).is_none());
            assert_eq!(
                game.tags_of(crate::game::commands::Target::Mob(id)),
                vec!["converted".to_string()],
                "the cured villager keeps the zombie villager's tags"
            );
            assert_eq!(
                game.custom_data_of(crate::game::commands::Target::Mob(id)),
                Some(data),
                "the cured villager keeps the zombie villager's custom data"
            );
            assert_eq!(
                MARK.get_existing(game, Holder::Entity(id)),
                Ok(Some(9)),
                "the copied attachment is queryable on the cured villager"
            );
        });
    }

    // The cube split's team transfer (`ConversionType.SPLIT_ON_DEATH`) is
    // covered on main by `split_cube_children_inherit_the_parents_team`
    // (game::creatures::tests, #22059), which this PR's merge keeps.
}
