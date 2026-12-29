//! Player advancement triggers. Mods report an event to the same matching and
//! reward paths as built-in gameplay, or supply a test for a trigger they own.
use super::{Game, advancements::item_view, commands::Target};
use horizon_client::advancements::{self as adv, EntityView};
use mod_api::{
    CriterionContext, CriterionTest, CriterionTestError, EntityRef, Identifier, MobRef, PlayerRef,
    TriggerCriterionError,
};
use serde_json::Value;
use std::{cell::Cell, sync::Arc};

/// One open criterion of a mod's trigger, as the mod's test sees it.
struct NativeCriterion<'a> {
    conditions: &'a Value,
    world: &'a dyn adv::World,
    defaults: Arc<std::collections::HashMap<String, horizon_core::nbt::Compound>>,
}

impl CriterionContext for NativeCriterion<'_> {
    fn conditions_json(&self) -> String {
        self.conditions.to_string()
    }

    /// Whether `stack` passes the item predicate under `key` in the
    /// conditions, as the game's own triggers read an `ItemPredicate`:
    /// `items` (an id, a list or a `#tag`), `count`, and every entry of
    /// `components` and `predicates`. A missing key passes, as an absent
    /// `Optional<ItemPredicate>` does.
    fn item(&self, key: &str, stack: &mod_api::ItemStack) -> bool {
        let Ok(stack) = super::api_values::stack_value(stack) else {
            return false;
        };
        adv::item(
            &self.conditions[key],
            &item_view(&stack, &self.defaults),
            self.world,
        )
    }

    /// Whether `entity_type` passes the entity-type predicate under `key` in
    /// the conditions, as vanilla's `EntityTypePredicate` reads one: a single
    /// entity identifier, a list of identifiers or `#tag`s, or a `#tag`. A
    /// missing key passes, as an absent `Optional<EntityTypePredicate>` does.
    /// Tag lookups use the target player's world.
    fn entity_type(&self, key: &str, entity_type: &str) -> bool {
        let Ok(id) = Identifier::parse(entity_type) else {
            return false;
        };
        if id.path().is_empty() {
            return false;
        }
        let predicate = &self.conditions[key];
        // A list holds ids and tags only; `id_matches` would pass a null in it.
        if predicate
            .as_array()
            .is_some_and(|list| list.iter().any(|x| !x.is_string()))
        {
            return false;
        }
        adv::id_matches(predicate, "entity_type", &id.to_string(), self.world)
    }
}

impl Game<'_> {
    /// Fires the mod's criteria trigger `trigger` (`mymod:pipe_connected`)
    /// for `player`: vanilla's
    /// `SimpleCriterionTrigger.trigger`. Each criterion of theirs with that
    /// trigger, not yet granted, of an advancement not yet done, is tested
    /// by `test` and then by its `player` predicate; those that pass are
    /// granted, and an advancement they complete is awarded with its toast,
    /// chat line and rewards, as the game's own triggers award.
    ///
    /// The acting player is reached inside their hook; another live player
    /// is reached in their own level, including during a guest's turn. An
    /// outer player displaced by a nested turn is unavailable. `Ok(())`
    /// means the player was reached, whether or not anything was granted.
    /// A stale/offline/displaced handle, a remote client, or a `minecraft:`
    /// trigger or empty id is refused with a typed reason.
    ///
    /// `test` is lent to this call only. A failed test stops further testing
    /// and reports `Test`; earlier matching criteria may already be granted.
    pub(super) fn player_trigger_criterion(
        &mut self,
        player: PlayerRef,
        trigger: &Identifier,
        test: Arc<dyn CriterionTest>,
    ) -> Result<(), TriggerCriterionError> {
        if trigger.namespace().is_empty()
            || trigger.path().is_empty()
            || trigger.namespace() == "minecraft"
        {
            return Err(TriggerCriterionError::InvalidTrigger);
        }
        self.with_criterion_player(player, |g| {
            g.trigger_mod_criteria(&trigger.to_string(), test.as_ref())
        })
    }

    /// Check identity before the swap, then resolve positions and entities
    /// and award any rewards in the player's own level.
    fn with_criterion_player(
        &mut self,
        player: PlayerRef,
        fire: impl FnOnce(&mut Self) -> Result<(), TriggerCriterionError>,
    ) -> Result<(), TriggerCriterionError> {
        if self.remote.is_some() {
            return Err(TriggerCriterionError::NotServer);
        }
        let target = self
            .player_handle_read(player)
            .and_then(|_| self.native_entity_target(player.entity()))
            .ok_or(TriggerCriterionError::PlayerUnavailable)?;
        self.for_player(target, fire)
            .ok_or(TriggerCriterionError::PlayerUnavailable)?
    }

    /// Fire only `default_block_use` for a use a mod handled.
    pub(super) fn player_trigger_block_use(
        &mut self,
        player: PlayerRef,
        pos: [i32; 3],
    ) -> Result<(), TriggerCriterionError> {
        self.with_block_use_player(player, pos, |g| {
            g.trigger_default_block_use(pos);
        })
    }

    /// Fire only `item_used_on_block` against the pre-use snapshot.
    pub(super) fn player_trigger_item_used_on_block(
        &mut self,
        player: PlayerRef,
        pos: [i32; 3],
        original: &horizon_client::items::ItemStack,
    ) -> Result<(), TriggerCriterionError> {
        self.with_block_use_player(player, pos, |g| {
            g.trigger_block("minecraft:item_used_on_block", pos, original);
        })
    }

    /// `ItemUsedOnLocationTrigger.trigger` after placement, before shrinking the tool.
    pub(super) fn player_trigger_placed_block(
        &mut self,
        player: PlayerRef,
        pos: [i32; 3],
        tool: &horizon_client::items::ItemStack,
    ) -> Result<(), TriggerCriterionError> {
        self.with_block_use_player(player, pos, |g| {
            g.trigger_block("minecraft:placed_block", pos, tool);
        })
    }

    fn with_block_use_player(
        &mut self,
        player: PlayerRef,
        pos: [i32; 3],
        fire: impl FnOnce(&mut Self),
    ) -> Result<(), TriggerCriterionError> {
        self.with_criterion_player(player, |g| {
            if !g.world.chunks.contains_key(&(pos[0] >> 4, pos[2] >> 4)) {
                return Err(TriggerCriterionError::UnloadedChunk);
            }
            fire(g);
            Ok(())
        })
    }

    /// Fire `minecraft:consume_item` for `player` with `stack`.
    pub(super) fn player_trigger_consume_item(
        &mut self,
        player: PlayerRef,
        stack: &horizon_client::items::ItemStack,
    ) -> Result<(), TriggerCriterionError> {
        self.fire_item_criterion(player, "minecraft:consume_item", stack)
    }

    /// `FilledBucketTrigger.trigger` with the result of filling the bucket.
    pub(super) fn player_trigger_filled_bucket(
        &mut self,
        player: PlayerRef,
        filled: &horizon_client::items::ItemStack,
    ) -> Result<(), TriggerCriterionError> {
        self.fire_item_criterion(player, "minecraft:filled_bucket", filled)
    }

    /// `UsedTotemTrigger.trigger` with the copy of the death protector.
    pub(super) fn player_trigger_used_totem(
        &mut self,
        player: PlayerRef,
        protector: &horizon_client::items::ItemStack,
    ) -> Result<(), TriggerCriterionError> {
        self.fire_item_criterion(player, "minecraft:used_totem", protector)
    }

    fn fire_item_criterion(
        &mut self,
        player: PlayerRef,
        name: &str,
        stack: &horizon_client::items::ItemStack,
    ) -> Result<(), TriggerCriterionError> {
        self.with_criterion_player(player, |g| {
            g.trigger_item(name, stack);
            Ok(())
        })
    }

    /// `SummonedEntityTrigger.trigger` for the one player the caller chose.
    pub(super) fn player_trigger_summoned_entity(
        &mut self,
        player: PlayerRef,
        entity: EntityRef,
    ) -> Result<(), TriggerCriterionError> {
        self.with_criterion_player(player, |g| {
            let target = g.criterion_entity(entity)?;
            g.trigger_entity_criterion("minecraft:summoned_entity", target);
            Ok(())
        })
    }

    /// `TameAnimalTrigger.trigger` takes an Animal. Its optional entity
    /// predicate can be absent, so check the class before testing criteria.
    pub(super) fn player_trigger_tame_animal(
        &mut self,
        player: PlayerRef,
        animal: MobRef,
    ) -> Result<(), TriggerCriterionError> {
        self.with_criterion_player(player, |g| {
            let target = g.criterion_entity(animal.entity())?;
            if !matches!(target, Target::Mob(id) if g.mob_by_id(id)
                .is_some_and(|m| horizon_client::mobs::drops::is_animal(m.species())))
            {
                return Err(TriggerCriterionError::NotAnimal);
            }
            g.trigger_entity_criterion("minecraft:tame_animal", target);
            Ok(())
        })
    }

    fn trigger_entity_criterion(&mut self, trigger: &str, target: Target) {
        self.load_advancements();
        let mut view = self.entity_view_asking(target, adv::FactsAsked::ALL);
        // Mob views already include NBT when requested. Other targets need
        // the same live compound as an entity predicate in a command.
        if view.nbt.is_none() && self.adv.tree.may_test_nbt(trigger) {
            view.nbt = self.command_target_nbt(target);
        }
        self.trigger_entity(trigger, "entity", &view);
    }

    fn criterion_entity(&self, entity: EntityRef) -> Result<Target, TriggerCriterionError> {
        // Player handles resolve server-wide, including records temporarily
        // displaced by an outer turn. Only a body in this level can be tested.
        self.native_entity_target(entity)
            .filter(|&t| {
                self.target_level(t) == self.dim
                    && self.resident_source_target_visible(self.dim.key(), t)
            })
            .filter(|t| match t {
                Target::Guest(conn) => !self.lan_guest_swaps.contains(conn),
                Target::Mob(id) => self.mob_by_id(*id).is_some_and(|m| !m.removed),
                _ => true,
            })
            .ok_or(TriggerCriterionError::EntityUnavailable)
    }

    /// `trigger` for a mod's trigger, for the player in place.
    fn trigger_mod_criteria(
        &mut self,
        trigger: &str,
        test: &dyn CriterionTest,
    ) -> Result<(), TriggerCriterionError> {
        let me = self.player_entity_for(trigger);
        let defaults = self.items().component_defaults.clone();
        let refused = Cell::new(None);
        self.trigger(trigger, |conditions, world| {
            if refused.get().is_some() {
                return false;
            }
            match passes(conditions, &me, world, &defaults, test) {
                Ok(pass) => pass,
                Err(error) => {
                    refused.set(Some(error));
                    false
                }
            }
        });
        refused
            .get()
            .map_or(Ok(()), |error| Err(TriggerCriterionError::Test(error)))
    }
}

/// `SimpleCriterionTrigger.trigger`'s test of one criterion for the player
/// `me`: the mod's matcher, then the `player` predicate, in the player's own
/// context (`EntityPredicate.createContext(player, player)`).
fn passes(
    conditions: &Value,
    me: &EntityView,
    world: &dyn adv::World,
    defaults: &Arc<std::collections::HashMap<String, horizon_core::nbt::Compound>>,
    test: &dyn CriterionTest,
) -> Result<bool, CriterionTestError> {
    let player = adv::Entities {
        this: Some(me),
        origin: me.position,
        tool: None,
        block_pos: None,
    };
    Ok(test.test(&NativeCriterion {
        conditions,
        world,
        defaults: defaults.clone(),
    })? && adv::conditions(&conditions["player"], &player, world))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::ItemStack;
    use serde_json::json;
    use std::collections::BTreeMap;

    struct Plains;
    impl adv::World for Plains {
        fn dimension(&self) -> &str {
            "minecraft:overworld"
        }
        fn weather(&self) -> (bool, bool) {
            (false, false)
        }
        fn biome(&self, _: [i32; 3]) -> String {
            "minecraft:plains".into()
        }
        fn structures(&self, _: [i32; 3]) -> Vec<String> {
            Vec::new()
        }
        fn block(&self, _: [i32; 3]) -> (String, BTreeMap<String, String>) {
            ("minecraft:air".into(), BTreeMap::new())
        }
        fn fluid(&self, _: [i32; 3]) -> Option<String> {
            None
        }
        fn can_see_sky(&self, _: [i32; 3]) -> bool {
            true
        }
        fn light(&self, _: [i32; 3]) -> i32 {
            15
        }
        fn smokey(&self, _: [i32; 3]) -> bool {
            false
        }
        fn in_tag(&self, registry: &str, tag: &str, id: &str) -> bool {
            (registry == "item" && tag == "c:ingots/copper" && id == "minecraft:copper_ingot")
                || (registry == "entity_type"
                    && ((tag == "minecraft:undead" && id == "minecraft:zombie")
                        || (tag == "c:bosses" && id == "mymod:iron_titan")))
        }
    }

    /// A mod's `pipe_connected` criterion: the pipe's item by a convention
    /// tag, and only for a player on fire (a loot condition list, as
    /// vanilla's advancements write `player`).
    fn criterion() -> Value {
        json!({
            "pipe": {"items": "#c:ingots/copper", "count": {"min": 2}},
            "player": [{
                "condition": "minecraft:entity_properties",
                "entity": "this",
                "predicate": {"flags": {"is_on_fire": true}}
            }]
        })
    }

    struct ItemTest {
        key: &'static str,
        stack: ItemStack,
    }

    impl CriterionTest for ItemTest {
        fn test(&self, criterion: &dyn CriterionContext) -> Result<bool, CriterionTestError> {
            Ok(criterion.item(self.key, &self.stack))
        }
    }

    #[test]
    fn a_mods_criterion_takes_its_own_test_and_the_player_predicate() {
        crate::game::api_values::install_parts(&[]).unwrap();
        mod_api::__private::resolve_items(["minecraft:stick"]).unwrap();
        mod_platform::__private::install(Default::default());
        crate::game::api_values::install_parts(&[]).unwrap();
        mod_api::__private::resolve_items(["minecraft:copper_ingot", "minecraft:iron_ingot"])
            .unwrap();
        let burning = EntityView {
            kind: "minecraft:player".into(),
            on_fire: true,
            ..EntityView::default()
        };
        let calm = EntityView {
            on_fire: false,
            ..burning.clone()
        };
        let copper = ItemStack::new(
            mod_api::__private::item_key("minecraft:copper_ingot").unwrap(),
            2,
        )
        .unwrap();
        let pipe = |stack: &ItemStack| ItemTest {
            key: "pipe",
            stack: stack.clone(),
        };
        let c = criterion();
        assert_eq!(
            passes(
                &c,
                &burning,
                &Plains,
                &Arc::new(std::collections::HashMap::new()),
                &pipe(&copper)
            ),
            Ok(true)
        );
        assert_eq!(
            passes(
                &c,
                &calm,
                &Plains,
                &Arc::new(std::collections::HashMap::new()),
                &pipe(&copper)
            ),
            Ok(false),
            "the player predicate"
        );
        let one = ItemStack::new(
            mod_api::__private::item_key("minecraft:copper_ingot").unwrap(),
            1,
        )
        .unwrap();
        assert_eq!(
            passes(
                &c,
                &burning,
                &Plains,
                &Arc::new(std::collections::HashMap::new()),
                &pipe(&one)
            ),
            Ok(false),
            "the item's count"
        );
        let iron = ItemStack::new(
            mod_api::__private::item_key("minecraft:iron_ingot").unwrap(),
            2,
        )
        .unwrap();
        assert_eq!(
            passes(
                &c,
                &burning,
                &Plains,
                &Arc::new(std::collections::HashMap::new()),
                &pipe(&iron)
            ),
            Ok(false),
            "the tag"
        );
        // A criterion without the key or any conditions passes the item test.
        let any = ItemTest {
            key: "filter",
            stack: iron,
        };
        assert_eq!(
            passes(
                &c,
                &burning,
                &Plains,
                &Arc::new(std::collections::HashMap::new()),
                &any
            ),
            Ok(true)
        );
        assert_eq!(
            passes(
                &Value::Null,
                &calm,
                &Plains,
                &Arc::new(std::collections::HashMap::new()),
                &any
            ),
            Ok(true)
        );
        let context = NativeCriterion {
            conditions: &c,
            world: &Plains,
            defaults: Default::default(),
        };
        assert_eq!(
            serde_json::from_str::<Value>(&context.conditions_json()).unwrap(),
            c
        );
        assert_eq!(
            NativeCriterion {
                conditions: &Value::Null,
                world: &Plains,
                defaults: Default::default()
            }
            .conditions_json(),
            "null"
        );
    }

    #[test]
    fn an_unavailable_test_is_not_a_nonmatching_criterion() {
        struct Unavailable;
        impl CriterionTest for Unavailable {
            fn test(&self, _: &dyn CriterionContext) -> Result<bool, CriterionTestError> {
                Err(CriterionTestError::Unavailable)
            }
        }
        assert_eq!(
            passes(
                &criterion(),
                &EntityView::default(),
                &Plains,
                &Arc::new(std::collections::HashMap::new()),
                &Unavailable,
            ),
            Err(CriterionTestError::Unavailable)
        );
    }

    struct EntityTypeTest {
        key: &'static str,
        entity_type: &'static str,
    }

    impl CriterionTest for EntityTypeTest {
        fn test(&self, criterion: &dyn CriterionContext) -> Result<bool, CriterionTestError> {
            Ok(criterion.entity_type(self.key, self.entity_type))
        }
    }

    #[test]
    fn a_mods_criterion_matches_entity_type_ids_lists_and_tags() {
        let conditions = json!({
            "exact": "minecraft:zombie",
            "short": "cow",
            "tag": "#undead",
            "custom_tag": "#c:bosses",
            "list": ["minecraft:cow", "#c:bosses"],
            "empty_list": [],
            "null_list": [null],
            "empty_namespace": ":zombie",
            "bad_shape": {"type": "minecraft:zombie"},
            "player": [{
                "condition": "minecraft:entity_properties",
                "entity": "this",
                "predicate": {"flags": {"is_on_fire": true}}
            }]
        });
        let context = NativeCriterion {
            conditions: &conditions,
            world: &Plains,
            defaults: Default::default(),
        };

        // Exact identifier (qualified and unqualified input/condition).
        assert!(context.entity_type("exact", "minecraft:zombie"));
        assert!(context.entity_type("exact", "zombie"));
        assert!(!context.entity_type("exact", "minecraft:skeleton"));
        assert!(context.entity_type("short", "minecraft:cow"));
        assert!(context.entity_type("short", "cow"));

        // Entity-type tag lookup through the target player's world.
        assert!(context.entity_type("tag", "minecraft:zombie"));
        assert!(context.entity_type("tag", "zombie"));
        assert!(!context.entity_type("tag", "minecraft:cow"));
        assert!(context.entity_type("custom_tag", "mymod:iron_titan"));
        assert!(!context.entity_type("custom_tag", "minecraft:zombie"));

        // Collection of identifiers and tags; empty list matches nothing.
        assert!(context.entity_type("list", "minecraft:cow"));
        assert!(context.entity_type("list", "mymod:iron_titan"));
        assert!(!context.entity_type("list", "minecraft:pig"));
        assert!(!context.entity_type("empty_list", "minecraft:cow"));
        assert!(!context.entity_type("null_list", "minecraft:cow"));
        assert!(context.entity_type("empty_namespace", "minecraft:zombie"));

        // Missing key and absent conditions pass; invalid ids and non-predicate shapes fail.
        assert!(context.entity_type("missing", "minecraft:pig"));
        assert!(!context.entity_type("missing", ""));
        assert!(!context.entity_type("missing", "minecraft:"));
        assert!(!context.entity_type("missing", "bad id!"));
        assert!(!context.entity_type("bad_shape", "minecraft:zombie"));

        let burning = EntityView {
            kind: "minecraft:player".into(),
            on_fire: true,
            ..EntityView::default()
        };
        let calm = EntityView {
            on_fire: false,
            ..burning.clone()
        };
        let test = EntityTypeTest {
            key: "list",
            entity_type: "mymod:iron_titan",
        };
        assert_eq!(
            passes(&conditions, &burning, &Plains, &Default::default(), &test),
            Ok(true)
        );
        assert_eq!(
            passes(&conditions, &calm, &Plains, &Default::default(), &test),
            Ok(false),
            "the player predicate still gates the criterion"
        );
        assert_eq!(
            passes(&Value::Null, &calm, &Plains, &Default::default(), &test),
            Ok(true),
            "absent conditions pass"
        );
    }
}
