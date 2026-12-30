//! Named loot rolls from server mods. The old fishing-style call only supplied
//! the presence of THIS_ENTITY. The parameterized call captures the entity too.

use crate::game::{Game, api_values::TryIntoEngine, commands::terrain_cmds::loot_location_block};
use horizon_core::{nbt::Tag, random::RandomSource};
use horizon_items::items::{ItemStack, LootTableRoll};
use horizon_world::loot::{LootEntity, LootPlace, with_native_loot_place};
use mod_api::{LevelRef, LootBlockEntity, LootRoll, StackWriteError};

impl Game<'_> {
    pub(in crate::game) fn level_roll_loot_with(
        &mut self,
        level: LevelRef,
        table: &str,
        roll: &LootRoll,
    ) -> Result<Option<Vec<ItemStack>>, StackWriteError> {
        // The tool is nested in an API record. Apply the same checked conversion
        // as the generated boundary for the direct tool argument to roll_loot.
        let tool = roll.tool.try_into_engine(self.items())?;
        Ok(self.roll_with_params(level, table, roll, tool.as_ref()))
    }

    fn roll_with_params(
        &mut self,
        level: LevelRef,
        table: &str,
        roll: &LootRoll,
        tool: Option<&ItemStack>,
    ) -> Option<Vec<ItemStack>> {
        let luck = roll.luck.unwrap_or_default();
        if !self.level_in_place(level)
            || !self.items().has_loot_table(table)
            || !(-1024.0..=1024.0).contains(&luck)
            || roll
                .origin
                .is_some_and(|p| !p.into_iter().all(f64::is_finite))
            || roll.explosion_radius.is_some_and(|r| !r.is_finite())
        {
            return None;
        }
        // The roll borrows this block state while callbacks can mutate the game.
        let registry;
        let block = match roll.block_state {
            Some(state) => {
                registry = self.pack.assets.registry.clone();
                Some(registry.state(state.try_into_engine(&()).ok()?)?)
            }
            None => None,
        };
        let entity = match roll.entity {
            Some(handle) => Some(self.death_loot_entity(self.native_entity_target(handle)?)?),
            None => None,
        };
        let data = entity.as_ref().and_then(|_| self.server_loot.get());
        let matcher = |predicate: &serde_json::Value, entity: &LootEntity| {
            data.as_ref()
                .is_some_and(|data| data.entity_matches(predicate, Some(entity)))
        };
        // A location_check reads the level at ORIGIN, even when the roll
        // names a different (or no) BLOCK_STATE and BLOCK_ENTITY.
        let mut place = match roll.origin {
            Some(origin) => self.loot_place_at(origin, None),
            None => self.hit_place(None),
        };
        if let Some(source) = &roll.block_entity {
            match source {
                LootBlockEntity::Loaded(handle) => {
                    let ((x, y, z), name) = self.native_block_entity_write_target(*handle)?;
                    let pos = [x, y, z];
                    set_block_entity(
                        &mut place,
                        self.loot_block_entity(pos, &name)?,
                        self.mod_entity_components(pos),
                    );
                }
                LootBlockEntity::Saved(data) => {
                    if data
                        .values()
                        .any(|tag| horizon_client::nbt_path::too_deep(tag, 1))
                    {
                        return None;
                    }
                    set_block_entity(&mut place, Tag::Compound(data.clone()), None);
                }
                _ => return None,
            }
        }
        self.roll_level_table(
            table,
            place,
            LootTableRoll {
                held: tool,
                this: entity.as_ref().map(|e| (e, &matcher as &_)),
                block,
                explosion_radius: roll.explosion_radius,
                luck,
                ..Default::default()
            },
        )
    }

    /// The roll's predicates borrow the level for reads. Lend the roll its
    /// random source and return it with exactly the draws the table consumed.
    fn roll_level_table(
        &mut self,
        table: &str,
        place: LootPlace,
        roll: LootTableRoll<'_>,
    ) -> Option<Vec<ItemStack>> {
        let origin = place.origin;
        let mut drops =
            with_native_loot_place(place, || match self.items().loot_sequence(table) {
                Some(sequence) => {
                    let mut random = self.rand_sequences.lend(&sequence, self.level.seed);
                    let drops = self.roll_table_at(table, origin, roll, &mut random);
                    self.rand_sequences.give_back(sequence, random);
                    drops
                }
                None => {
                    let mut random = self.world.random.clone();
                    let drops = self.roll_table_at(table, origin, roll, &mut random);
                    self.world.random = random;
                    drops
                }
            })?;
        self.search_drop_maps(&mut drops, origin, false);
        Some(drops)
    }

    fn roll_table_at(
        &self,
        table: &str,
        origin: Option<[f64; 3]>,
        roll: LootTableRoll<'_>,
        random: &mut impl RandomSource,
    ) -> Option<Vec<ItemStack>> {
        let location = |condition: &serde_json::Value| self.roll_location_check(origin, condition);
        self.items().roll_loot_table_with(
            table,
            LootTableRoll {
                location: Some(&location),
                ..roll
            },
            random,
        )
    }

    /// `LocationCheck.test` applies the whole predicate at ORIGIN + offset.
    /// The level provides the block entity there, independent of BLOCK_ENTITY.
    fn roll_location_check(
        &self,
        origin: Option<[f64; 3]>,
        condition: &serde_json::Value,
    ) -> Option<bool> {
        let Some(origin) = origin else {
            return Some(false);
        };
        let offset =
            ["offsetX", "offsetY", "offsetZ"].map(|axis| condition[axis].as_i64().unwrap_or(0));
        let predicate = &condition["predicate"];
        let block = &predicate["block"];
        let components = block["components"]
            .as_object()
            .is_some_and(|c| !c.is_empty());
        let needs_entity = components || !block["nbt"].is_null();
        if offset == [0; 3] && !needs_entity {
            // The roll already captured the other level facts at the origin.
            return None;
        }
        if let Some(matches) = loot_location_block(
            condition,
            origin.map(|x| x.floor() as i32),
            &self.world.chunks,
            &self.pack.assets.registry,
            self.items(),
        ) {
            return Some(matches);
        }
        let at = std::array::from_fn(|i| origin[i] + offset[i] as f64);
        let mut place = self.loot_place_at(at, None);
        let pos = at.map(|x| x.floor() as i32);
        if needs_entity
            && let Some(state) = &place.block
            && let Some(tag) = self.loot_block_entity(pos, &state.name)
        {
            if components {
                set_block_entity(&mut place, tag, self.mod_entity_components(pos));
            } else {
                place.block_entity = Some(tag);
            }
        }
        // The captured place already includes the offset.
        let here = serde_json::json!({"predicate": predicate});
        Some(self.items().matches_loot_location(&here, &place))
    }
}

fn set_block_entity(
    place: &mut LootPlace,
    tag: Tag,
    implicit: Option<horizon_core::nbt::Compound>,
) {
    place.block_entity_components = Some(Tag::Compound(
        crate::block_entity_item::collected_components(&tag),
    ));
    crate::game::api_values::add_implicit_components(&mut place.block_entity_components, implicit);
    place.block_entity = Some(tag);
}
