// Included in advancements/mod.rs to preserve its existing module scope.

/// The game's world for predicates.
struct View<'a, 'g>(&'a Game<'g>);
impl adv::World for View<'_, '_> {
    fn predicate(&self, id: &str) -> Option<&Value> {
        self.0.fns.store.predicates.get(id)
    }
    /// The entity a relation names (`TargetedEntityPredicate`): the local
    /// player with every fact a player predicate may read, or a live mob by
    /// id. The view names its own target rather than expanding it, so a
    /// target pair that points at each other cannot recurse.
    fn entity_view(&self, who: Who) -> Option<EntityView> {
        use super::commands::Target;
        match who {
            Who::Player => self.0.player.as_ref().map(|_| {
                self.0
                    .entity_view_asking(Target::Player, adv::FactsAsked::ALL)
            }),
            Who::Mob(id) => self
                .0
                .mobs
                .iter()
                .find(|m| m.id == id)
                .map(|m| self.0.mob_entity(m)),
        }
    }
    fn dimension(&self) -> &str {
        self.0.dim.id()
    }
    /// `WeatherCheck.test`'s level queries, using dimension-aware effective levels.
    fn weather(&self) -> (bool, bool) {
        let (rain, thunder) = self.0.weather_levels(1.0);
        (f64::from(rain) > 0.2, f64::from(thunder) > 0.9)
    }
    fn clock_time(&self, clock: &str) -> Option<i64> {
        Some(self.0.command_clock_time(clock))
    }
    fn int_providers(&self) -> Option<&HashMap<String, Value>> {
        let game = self.0;
        world_providers!(game).registry("minecraft:context_int_provider")
    }
    fn biome(&self, p: [i32; 3]) -> String {
        self.0
            .world
            .chunks
            .get(&(p[0] >> 4, p[2] >> 4))
            .map(|c| {
                self.0
                    .res
                    .biomes()
                    .get(c.biome(p[0], p[1], p[2]))
                    .name
                    .clone()
            })
            .unwrap_or_default()
    }
    fn structures(&self, p: [i32; 3]) -> Vec<String> {
        self.0.structures_at(p)
    }
    fn block(&self, p: [i32; 3]) -> (String, BTreeMap<String, String>) {
        let state = self.0.world.block(p[0], p[1], p[2]);
        let name = self.0.res.facts().get(state).name.to_string();
        let props = self
            .0
            .pack
            .assets
            .registry
            .state(state)
            .map(|s| {
                s.properties
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        (name, props)
    }
    fn block_property_values(&self, block: &str, property: &str) -> Option<Vec<String>> {
        let values = self.0.pack.assets.registry.property_values(block, property);
        (!values.is_empty()).then(|| values.into_iter().map(str::to_owned).collect())
    }
    fn fluid(&self, p: [i32; 3]) -> Option<String> {
        let loaded = self.0.world.is_loaded_at(p[0], p[1], p[2]);
        loaded.then(|| self.0.fluid_state(p).0)
    }
    fn fluid_properties(&self, p: [i32; 3]) -> BTreeMap<String, String> {
        let (_, properties) = self.0.fluid_state(p);
        properties
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect()
    }
    /// `Level.canSeeSky`: sky light 15 at the position, whatever stands
    /// above it, as `MobWorld` reads it for the spawn rules.
    fn can_see_sky(&self, p: [i32; 3]) -> bool {
        self.0.mob_world_base(&[]).can_see_sky(p[0], p[1], p[2])
    }
    fn light(&self, p: [i32; 3]) -> i32 {
        let l = self.0.world.light(p[0], p[1], p[2]);
        i32::from((l >> 4).max(l & 15))
    }
    /// `CampfireBlock.isSmokeyPos`: share the beehive smoke test.
    fn smokey(&self, p: [i32; 3]) -> bool {
        self.0.smokey_at(p)
    }
    fn block_entity_nbt(&self, p: [i32; 3]) -> Option<horizon_core::nbt::Tag> {
        self.0.block_entity_nbt(p)
    }
    fn item_prototype(&self, item: &str) -> Option<horizon_core::nbt::Tag> {
        let prototype = self.0.items().component_defaults.get(item)?;
        Some(horizon_core::nbt::Tag::Compound(prototype.clone()))
    }
    fn in_tag(&self, registry: &str, tag: &str, id: &str) -> bool {
        // The world's packs' tags over the game's own, as the server's
        // registries bind them (`TagLoader.loadTagsForExistingRegistries`).
        if let Some(tags) = self
            .0
            .world_tables
            .as_ref()
            .and_then(|t| t.pack_tags.get(registry))
        {
            return tags.get(tag).is_some_and(|t| t.contains(id));
        }
        let items = self.0.items();
        match registry {
            "item" => items.item_in_tag(tag, id),
            "fluid" => items.fluid_in_tag(tag, id),
            "block" => items.block_in_tag(tag, id),
            "entity_type" => self.0.entity_type_is(tag, id),
            "worldgen/biome" => self.0.res.mob_data().biome_has(tag, id),
            "worldgen/structure" => vanilla_structure_tags(&self.0.options.resources)
                .get(tag)
                .is_some_and(|t| t.contains(id)),
            "damage_type" => self
                .0
                .health_resources
                .damage
                .id(id)
                .is_some_and(|source| self.0.health_resources.damage.in_tag(source, tag)),
            // The registries only a predicate names (trims, attributes, enchantments):
            // read from the packs' files, as the commands do.
            _ => {
                let mut tags = self
                    .0
                    .fns
                    .predicate_tags
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(members) = tags.get(registry).and_then(|tags| tags.get(tag)) {
                    return members.contains(id);
                }
                let members: std::collections::HashSet<_> = self
                    .0
                    .tag_entries(registry, tag)
                    .iter()
                    .map(|member| adv::full(member).into_owned())
                    .collect();
                let found = members.contains(id);
                tags.entry(registry.to_owned())
                    .or_default()
                    .insert(tag.to_owned(), members);
                found
            }
        }
    }
}
/// Predicate world view scoped to a single `trigger_criteria` evaluation: caches
/// repeated biome and structure queries at the same block position (e.g. the 50+
/// biome criteria of `minecraft:location` / `adventuring_time`) without allocating.
struct CachedView<'a, 'g> {
    game: &'a Game<'g>,
    biome: std::cell::Cell<Option<([i32; 3], &'a str)>>,
    structures: std::cell::RefCell<Option<([i32; 3], Vec<String>)>>,
}
impl<'a, 'g> CachedView<'a, 'g> {
    fn new(game: &'a Game<'g>) -> Self {
        Self {
            game,
            biome: std::cell::Cell::new(None),
            structures: std::cell::RefCell::new(None),
        }
    }
    fn biome_str(&self, p: [i32; 3]) -> &'a str {
        if let Some((cached_pos, name)) = self.biome.get()
            && cached_pos == p
        {
            return name;
        }
        let name = self
            .game
            .world
            .chunks
            .get(&(p[0] >> 4, p[2] >> 4))
            .map(|c| {
                self.game
                    .res
                    .biomes()
                    .get(c.biome(p[0], p[1], p[2]))
                    .name
                    .as_str()
            })
            .unwrap_or("");
        self.biome.set(Some((p, name)));
        name
    }
}
impl adv::World for CachedView<'_, '_> {
    fn predicate(&self, id: &str) -> Option<&Value> {
        self.game.fns.store.predicates.get(id)
    }
    fn dimension(&self) -> &str {
        self.game.dim.id()
    }
    fn weather(&self) -> (bool, bool) {
        View(self.game).weather()
    }
    fn clock_time(&self, clock: &str) -> Option<i64> {
        View(self.game).clock_time(clock)
    }
    fn int_providers(&self) -> Option<&HashMap<String, Value>> {
        let game = self.game;
        world_providers!(game).registry("minecraft:context_int_provider")
    }
    fn biome(&self, p: [i32; 3]) -> String {
        self.biome_str(p).to_owned()
    }
    fn check_biome(&self, p: [i32; 3], f: &mut dyn FnMut(&str) -> bool) -> bool {
        f(self.biome_str(p))
    }
    fn structures(&self, p: [i32; 3]) -> Vec<String> {
        let mut cache = self.structures.borrow_mut();
        if let Some((cached_pos, list)) = cache.as_ref()
            && *cached_pos == p
        {
            return list.clone();
        }
        let list = self.game.structures_at(p);
        *cache = Some((p, list.clone()));
        list
    }
    fn any_structure(&self, p: [i32; 3], f: &mut dyn FnMut(&str) -> bool) -> bool {
        let hit = self
            .structures
            .borrow()
            .as_ref()
            .is_some_and(|(cached_pos, _)| *cached_pos == p);
        if !hit {
            *self.structures.borrow_mut() = Some((p, self.game.structures_at(p)));
        }
        let cache = self.structures.borrow();
        let Some((_, list)) = cache.as_ref() else {
            return false;
        };
        list.iter().any(|s| f(s))
    }
    fn block(&self, p: [i32; 3]) -> (String, BTreeMap<String, String>) {
        View(self.game).block(p)
    }
    fn block_property_values(&self, block: &str, property: &str) -> Option<Vec<String>> {
        View(self.game).block_property_values(block, property)
    }
    fn fluid(&self, p: [i32; 3]) -> Option<String> {
        View(self.game).fluid(p)
    }
    fn fluid_properties(&self, p: [i32; 3]) -> BTreeMap<String, String> {
        View(self.game).fluid_properties(p)
    }
    fn can_see_sky(&self, p: [i32; 3]) -> bool {
        View(self.game).can_see_sky(p)
    }
    fn light(&self, p: [i32; 3]) -> i32 {
        View(self.game).light(p)
    }
    fn smokey(&self, p: [i32; 3]) -> bool {
        View(self.game).smokey(p)
    }
    fn block_entity_nbt(&self, p: [i32; 3]) -> Option<horizon_core::nbt::Tag> {
        View(self.game).block_entity_nbt(p)
    }
    fn item_prototype(&self, item: &str) -> Option<horizon_core::nbt::Tag> {
        View(self.game).item_prototype(item)
    }
    fn in_tag(&self, registry: &str, tag: &str, id: &str) -> bool {
        View(self.game).in_tag(registry, tag, id)
    }
}
type Tags = std::collections::HashMap<String, std::collections::HashSet<String>>;
/// The game's own `worldgen/structure` tags (a world without data packs has
/// no `WorldTables` to hold them), loaded once for the resource root first
/// asked for.
fn vanilla_structure_tags(root: &std::path::Path) -> &'static Tags {
    static TAGS: std::sync::OnceLock<Tags> = std::sync::OnceLock::new();
    TAGS.get_or_init(|| {
        horizon_client::items::load_tags(
            root,
            "worldgen/structure",
            &horizon_world::loot::PackOverlay::NONE,
        )
        .unwrap_or_default()
    })
}
fn now_text() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs()) as i64;
    adv::date_text(secs)
}
impl Game<'_> {
    /// `ItemPredicate.test` (the `item_filter` of a filtered item modifier).
    pub(super) fn loot_item_filter(&self, predicate: &Value, s: &ItemStack) -> bool {
        adv::item(
            predicate,
            &item_view(s, &self.items().component_defaults),
            &View(self),
        )
    }
    /// `BaseContainerBlockEntity.canOpen`: whether the `lock` of the block
    /// entity at `key` keeps a player with this main hand out (`LockCode`).
    pub(super) fn container_locked_for(
        &self,
        key: (i32, i32, i32),
        spectator: bool,
        hand: Option<&ItemStack>,
    ) -> bool {
        let Some(lock) = self.world.block_lock(key) else {
            return false;
        };
        let lock = horizon_client::item_render::tag_json(lock);
        let hand = hand.map(|s| item_view(s, &self.items().component_defaults));
        !adv::can_unlock(&lock, spectator, hand.as_ref(), &View(self))
    }
}
/// `MinMaxBounds.Doubles.matchesSqr`: `sqr` against the bounds squared
/// (a missing one matches anything).
fn matches_sqr(v: &Value, sqr: f64) -> bool {
    let (min, max) = match v {
        Value::Null => (None, None),
        Value::Number(n) => (n.as_f64(), n.as_f64()),
        Value::Object(o) => (
            o.get("min").and_then(Value::as_f64),
            o.get("max").and_then(Value::as_f64),
        ),
        _ => return false,
    };
    !min.is_some_and(|m| m * m > sqr) && !max.is_some_and(|m| m * m < sqr)
}
