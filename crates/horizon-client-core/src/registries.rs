//! Registry contents and source state that commands validate and complete
//! arguments against (what the server's registry access holds).
use std::collections::BTreeMap;
use std::sync::Arc;

/// Large command tables are read by every resident region. A reload or a
/// local edit detaches only the table being changed. Source state such as
/// permission, sender and player names stays directly on each Registries.
#[derive(Clone, Debug, Default)]
pub struct RegistryMap<V>(Arc<BTreeMap<String, V>>);

impl<V> From<Arc<BTreeMap<String, V>>> for RegistryMap<V> {
    fn from(map: Arc<BTreeMap<String, V>>) -> Self {
        Self(map)
    }
}

impl<V> FromIterator<(String, V)> for RegistryMap<V> {
    fn from_iter<I: IntoIterator<Item = (String, V)>>(iter: I) -> Self {
        Self(Arc::new(iter.into_iter().collect()))
    }
}

impl<V> std::ops::Deref for RegistryMap<V> {
    type Target = BTreeMap<String, V>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<V: Clone> std::ops::DerefMut for RegistryMap<V> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        Arc::make_mut(&mut self.0)
    }
}

/// Registry contents and source state used to validate and complete arguments.
/// A selector token a mod registered: the word after `@` and the base selection it parses to,
/// before its `[...]` options.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectorToken {
    pub name: String,
    /// The completion's tooltip, a translation key.
    pub tooltip: String,
    /// Only players are candidates (`type=minecraft:player`).
    pub players_only: bool,
    /// At most this many results (`usize::MAX`: no limit).
    pub limit: usize,
    /// A `sort=` value: `nearest`, `furthest`, `random` or `arbitrary`.
    pub sort: &'static str,
}
/// Who a completion is for, when a mod's own argument type completes the text:
/// the player typing, whose command permission level is [`Registries::permission`].
/// The mod's provider decides what to offer; the game does not filter its answer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommandSender {
    /// The player's UUID.
    pub uuid: u128,
    /// Their account name.
    pub name: String,
}
#[derive(Clone, Debug, Default)]
pub struct Registries {
    /// Permission level of the command source.
    pub permission: u8,
    /// The player a completion is for, while a mod's argument type completes the
    /// text; `None` for the console and for a client completing its own commands
    /// before its profile is known.
    pub sender: Option<CommandSender>,
    pub items: Vec<String>,
    pub item_tags: Vec<String>,
    /// Block id -> (property, allowed values).
    pub blocks: RegistryMap<Vec<(String, Vec<String>)>>,
    pub block_tags: Vec<String>,
    /// Entity types that `summon` can create.
    pub summonable: Vec<String>,
    /// Every entity type (selector `type=`).
    pub entity_types: Vec<String>,
    pub effects: Vec<String>,
    pub enchantments: Vec<String>,
    pub structures: Vec<String>,
    pub biomes: Vec<String>,
    pub dimensions: Vec<String>,
    pub clocks: Vec<String>,
    pub timelines: Vec<String>,
    pub time_markers: Vec<String>,
    pub advancements: Vec<String>,
    /// Game rule name -> integer-valued.
    pub game_rules: Vec<(String, bool)>,
    pub players: Vec<String>,
    /// A dedicated server's lists, for the completions of `/op`, `/deop`, `/pardon`, `/pardon-ip` and
    /// `/whitelist`: the operators' names, the banned names and addresses, the whitelisted names.
    pub ops: Vec<String>,
    pub banned_players: Vec<String>,
    pub banned_ips: Vec<String>,
    pub whitelisted: Vec<String>,
    /// `ClientSuggestionProvider.customCompletionSuggestions`: the extra chat
    /// completions the server sent (ClientboundCustomChatCompletionsPacket),
    /// each once.
    pub custom_completions: std::collections::BTreeSet<String>,
    /// Scoreboard objective names, team names and tracked score holders.
    pub objectives: Vec<String>,
    pub teams: Vec<String>,
    pub tracked: Vec<String>,
    /// Loaded datapack functions (`ns:path`) and function tags (`ns:path`).
    pub functions: Vec<String>,
    /// `/data ... storage` ids.
    pub storages: Vec<String>,
    /// Boss bar ids and datapack predicate ids.
    pub bossbars: Vec<String>,
    pub predicates: Vec<String>,
    pub item_modifiers: Vec<String>,
    pub schedules: Vec<String>,
    pub stopwatches: Vec<String>,
    pub recipes: Vec<String>,
    pub sounds: Vec<String>,
    pub damage_types: Vec<String>,
    pub attributes: Vec<String>,
    pub loot_tables: Vec<String>,
    pub templates: Vec<String>,
    pub random_sequences: Vec<String>,
    pub datapacks_enabled: Vec<String>,
    pub datapacks_disabled: Vec<String>,
    pub function_tags: Vec<String>,
    /// The block the source is looking at (relevant coordinates).
    pub target_block: Option<[i32; 3]>,
    /// `ClientSuggestionProvider.getSelectedEntities`: the UUID of the
    /// entity under the crosshair (`Entity.getStringUUID`), if any.
    pub selected_entities: Vec<String>,
    /// `ClientSuggestionProvider.getAbsoluteCoordinates`: the exact point of
    /// that block hit, each coordinate as `%.2f` (`Locale.ROOT`).
    pub target_point: Option<[String; 3]>,
    /// Every registry's element and tag ids (`minecraft:item` -> ...), as
    /// the server's registry access and reloadable registries hold them.
    pub by_registry: RegistryMap<RegistryIds>,
    /// The selector tokens mods registered (`@allies`), in registration order.
    pub selector_tokens: Vec<SelectorToken>,
    /// Blocks whose default state has a block entity.
    pub block_entities: std::collections::BTreeSet<String>,
    /// Block tag -> member blocks.
    pub block_tag_members: RegistryMap<Vec<String>>,
    /// Data component types with a codec (not transient).
    pub persistent_components: Vec<String>,
    /// Recipes `/recipe` can give (not special).
    pub learnable_recipes: Vec<String>,
    /// Advancement id -> criterion names.
    pub advancement_criteria: RegistryMap<Vec<String>>,
    /// World clock -> time markers shown in commands.
    pub clock_time_markers: BTreeMap<String, Vec<String>>,
    /// Trigger objectives the source may use (`/trigger` suggestions).
    pub trigger_objectives: Vec<String>,
    /// Objectives with the `trigger` criterion -> holder -> whether its score is locked.
    pub trigger_scores: BTreeMap<String, BTreeMap<String, bool>>,
    /// The `ConfiguredFeature` codec for an inline `minecraft:worldgen/feature`
    /// value (`ResourceOrIdArgument`), where the source has the server's live
    /// features; None leaves the decode to when the command runs.
    pub inline_feature: Option<InlineFeatureCheck>,
    /// The tags the packs added to each registry of `by_registry`.
    pub pack_tags: BTreeMap<String, Vec<String>>,
}

/// A codec check of an inline value: its error message when it does not decode.
#[derive(Clone)]
pub struct InlineFeatureCheck(
    std::sync::Arc<dyn Fn(&horizon_core::nbt::Tag) -> Result<(), String> + Send + Sync>,
);
impl InlineFeatureCheck {
    pub fn new(
        check: impl Fn(&horizon_core::nbt::Tag) -> Result<(), String> + Send + Sync + 'static,
    ) -> Self {
        Self(std::sync::Arc::new(check))
    }
    pub fn check(&self, value: &horizon_core::nbt::Tag) -> Result<(), String> {
        (self.0)(value)
    }
}
impl std::fmt::Debug for InlineFeatureCheck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("InlineFeatureCheck(..)")
    }
}
/// The ids and tag ids of one registry.
#[derive(Clone, Debug, Default)]
pub struct RegistryIds {
    pub ids: Vec<String>,
    pub tags: Vec<String>,
}
const EMPTY: &[String] = &[];
/// Registries data packs reload: their ids come from the loaded packs, not
/// from vanilla's export, whose lists would shadow the live ones.
const RELOADED: [&str; 5] = [
    "minecraft:advancement",
    "minecraft:recipe",
    "minecraft:loot_table",
    "minecraft:predicate",
    "minecraft:item_modifier",
];
/// ClientboundCustomChatCompletionsPacket.Action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CustomCompletionAction {
    Add,
    Remove,
    Set,
}
impl CustomCompletionAction {
    /// `Action.BY_ID`: `ByIdMap.continuous` with `OutOfBoundsStrategy.ZERO`,
    /// so an unknown id is `ADD`.
    pub fn from_id(id: i32) -> Self {
        match id {
            1 => Self::Remove,
            2 => Self::Set,
            _ => Self::Add,
        }
    }
}
/// The completions a server can make the client keep, and their bytes together.
const MOST_COMPLETIONS: usize = 16_384;
const MOST_COMPLETION_BYTES: usize = 4 << 20;

fn add_completions(set: &mut std::collections::BTreeSet<String>, entries: &[String]) {
    // A full set takes nothing: no need to weigh it.
    if set.len() >= MOST_COMPLETIONS || entries.is_empty() {
        return;
    }
    let mut bytes: usize = set.iter().map(String::len).sum();
    for entry in entries {
        if set.len() >= MOST_COMPLETIONS {
            break;
        }
        if bytes + entry.len() <= MOST_COMPLETION_BYTES && set.insert(entry.clone()) {
            bytes += entry.len();
        }
    }
}

/// `ClientSuggestionProvider.modifyCustomCompletions`: the server adds,
/// removes or replaces the extra chat completions.
pub fn modify_custom_completions(
    set: &mut std::collections::BTreeSet<String>,
    action: CustomCompletionAction,
    entries: &[String],
) {
    match action {
        CustomCompletionAction::Add => add_completions(set, entries),
        CustomCompletionAction::Remove => {
            for e in entries {
                set.remove(e);
            }
        }
        CustomCompletionAction::Set => {
            set.clear();
            add_completions(set, entries);
        }
    }
}
impl Registries {
    /// `ClientSuggestionProvider.getCustomTabSuggestions`: what chat (not a
    /// command) completes, the online players' names with the server's custom
    /// completions, each once.
    pub fn custom_tab_suggestions(&self) -> std::collections::BTreeSet<&str> {
        self.players
            .iter()
            .chain(&self.custom_completions)
            .map(String::as_str)
            .collect()
    }
    /// Fill what the game did not build itself from vanilla's exported
    /// registries (`command-registries.json`, written by
    /// `VanillaCommandParseOracle registries`): built-in registries such as
    /// mob effects, data component types and dialogs, block entities and tag
    /// members. Registries that data packs reload stay with the game.
    pub fn fill_from_export(&mut self, r: &serde_json::Value) {
        fn strings(v: &serde_json::Value) -> Vec<String> {
            v.as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default()
        }
        let fill = |field: &mut Vec<String>, key: &str| {
            if field.is_empty() {
                *field = strings(&r[key]);
            }
        };
        fill(&mut self.effects, "effects");
        fill(&mut self.enchantments, "enchantments");
        fill(&mut self.attributes, "attributes");
        fill(&mut self.damage_types, "damage_types");
        fill(&mut self.templates, "templates");
        fill(&mut self.persistent_components, "persistent_components");
        fill(&mut self.learnable_recipes, "learnable_recipes");
        if self.summonable.is_empty() {
            self.summonable = strings(&r["summonable"]);
            self.summonable.sort();
            self.summonable.dedup();
        }
        if self.entity_types.is_empty() {
            self.entity_types = strings(&r["entity_types"]);
            self.entity_types.sort();
            self.entity_types.dedup();
        }
        for (name, entry) in r["by_registry"].as_object().into_iter().flatten() {
            if RELOADED.contains(&name.as_str()) || self.by_registry.contains_key(name) {
                continue;
            }
            self.by_registry.insert(
                name.clone(),
                RegistryIds {
                    ids: strings(&entry["ids"]),
                    tags: strings(&entry["tags"]),
                },
            );
        }
        if self.block_entities.is_empty() {
            self.block_entities = strings(&r["block_entities"]).into_iter().collect();
        }
        if self.block_tag_members.is_empty() {
            for (tag, members) in r["block_tag_members"].as_object().into_iter().flatten() {
                self.block_tag_members.insert(tag.clone(), strings(members));
            }
        }
        if self.clock_time_markers.is_empty() {
            for (clock, markers) in r["clock_time_markers"].as_object().into_iter().flatten() {
                self.clock_time_markers
                    .insert(clock.clone(), strings(markers));
            }
        }
        if self.advancement_criteria.is_empty() {
            for (id, criteria) in r["advancement_criteria"].as_object().into_iter().flatten() {
                self.advancement_criteria
                    .insert(id.clone(), strings(criteria));
            }
        }
    }
    /// Only what [`Self::fill_from_export`] takes from an export, to keep
    /// in place of the export itself (a third of its memory).
    pub fn from_export(r: &serde_json::Value) -> Self {
        let mut out = Self::default();
        out.fill_from_export(r);
        out
    }
    /// [`Self::fill_from_export`] from an export already read with
    /// [`Self::from_export`]: each field the game left empty, each registry
    /// it did not list.
    pub fn fill_from_exported(&mut self, e: &Self) {
        let fill = |field: &mut Vec<String>, from: &Vec<String>| {
            if field.is_empty() {
                field.clone_from(from);
            }
        };
        fill(&mut self.effects, &e.effects);
        fill(&mut self.enchantments, &e.enchantments);
        fill(&mut self.attributes, &e.attributes);
        fill(&mut self.damage_types, &e.damage_types);
        fill(&mut self.templates, &e.templates);
        fill(&mut self.persistent_components, &e.persistent_components);
        fill(&mut self.learnable_recipes, &e.learnable_recipes);
        if self.summonable.is_empty() {
            self.summonable.clone_from(&e.summonable);
            self.summonable.sort();
            self.summonable.dedup();
        }
        if self.entity_types.is_empty() {
            self.entity_types.clone_from(&e.entity_types);
            self.entity_types.sort();
            self.entity_types.dedup();
        }
        for (name, ids) in e.by_registry.iter() {
            if RELOADED.contains(&name.as_str()) {
                continue;
            }
            if let Some(own) = self.by_registry.get_mut(name) {
                // The world's damage types join before the export is read on its first open.
                if own.tags.is_empty() {
                    own.tags.clone_from(&ids.tags);
                }
                continue;
            }
            self.by_registry.insert(name.clone(), ids.clone());
        }
        if self.block_entities.is_empty() {
            self.block_entities.clone_from(&e.block_entities);
        }
        if self.block_tag_members.is_empty() {
            self.block_tag_members.clone_from(&e.block_tag_members);
        }
        if self.clock_time_markers.is_empty() {
            self.clock_time_markers.clone_from(&e.clock_time_markers);
        }
        if self.advancement_criteria.is_empty() {
            self.advancement_criteria
                .clone_from(&e.advancement_criteria);
        }
    }
    /// Add the damage catalog's types ([`Self::damage_types`]: content mods'
    /// and the world's packs' with vanilla's) to the commands'
    /// `minecraft:damage_type` ids, which the export lists for vanilla alone.
    /// `ResourceArgument` looks a type up in the server's registries, so
    /// `/damage` takes every type the world has. The export's tags stay. The
    /// ids are replaced, not extended: `by_registry` outlives a world, and a
    /// pack's type must not stay accepted in the next world opened.
    pub fn sync_damage_type_ids(&mut self) {
        if self.damage_types.is_empty() {
            return;
        }
        let mut ids = self.damage_types.clone();
        ids.sort();
        ids.dedup();
        self.by_registry
            .entry("minecraft:damage_type".into())
            .or_default()
            .ids = ids;
    }
    /// Replace both enchantment ID views (`enchantments` and
    /// `by_registry["minecraft:enchantment"].ids`) with the active sorted,
    /// deduplicated set while keeping existing registry tags intact.
    pub fn set_enchantment_ids(&mut self, mut ids: Vec<String>) {
        ids.sort();
        ids.dedup();
        self.enchantments = ids.clone();
        self.by_registry
            .entry("minecraft:enchantment".into())
            .or_default()
            .ids = ids;
    }
    /// The element ids of a registry (sorted). An entry the export or a
    /// sync left empty never shadows the field the game filled: a reloaded
    /// registry's live ids are the field's (`recipes`, `advancements`).
    pub fn ids(&self, registry: &str) -> &[String] {
        if let Some(r) = self.by_registry.get(registry)
            && !r.ids.is_empty()
        {
            return &r.ids;
        }
        match registry {
            "minecraft:item" => &self.items,
            "minecraft:entity_type" => &self.entity_types,
            "minecraft:mob_effect" => &self.effects,
            "minecraft:enchantment" => &self.enchantments,
            "minecraft:worldgen/structure" => &self.structures,
            "minecraft:worldgen/biome" => &self.biomes,
            "minecraft:world_clock" => &self.clocks,
            "minecraft:timeline" => &self.timelines,
            "minecraft:attribute" => &self.attributes,
            "minecraft:damage_type" => &self.damage_types,
            "minecraft:sound_event" => &self.sounds,
            "minecraft:predicate" => &self.predicates,
            "minecraft:item_modifier" => &self.item_modifiers,
            "minecraft:loot_table" => &self.loot_tables,
            "minecraft:recipe" => &self.recipes,
            "minecraft:advancement" => &self.advancements,
            _ => EMPTY,
        }
    }
    /// Replaces the tags the packs add to `registry`, one the export made, with `tags`:
    /// those the packs no longer define leave, and vanilla's stay.
    pub fn set_pack_tags(&mut self, registry: &str, mut tags: Vec<String>) {
        let Some(entry) = self.by_registry.get_mut(registry) else {
            return;
        };
        let old = self.pack_tags.remove(registry).unwrap_or_default();
        entry.tags.retain(|tag| !old.contains(tag));
        tags.retain(|tag| !entry.tags.contains(tag));
        entry.tags.extend_from_slice(&tags);
        entry.tags.sort();
        entry.tags.dedup();
        self.pack_tags.insert(registry.to_owned(), tags);
    }
    /// The tag ids of a registry (sorted).
    pub fn tags(&self, registry: &str) -> &[String] {
        if let Some(r) = self.by_registry.get(registry) {
            return &r.tags;
        }
        match registry {
            "minecraft:item" => &self.item_tags,
            "minecraft:block" => &self.block_tags,
            _ => EMPTY,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Registries, RegistryIds};

    #[test]
    fn a_reload_drops_the_tags_only_the_old_packs_had() {
        let mut reg = Registries::default();
        let entry = reg
            .by_registry
            .entry("minecraft:enchantment".into())
            .or_default();
        entry.tags = vec!["minecraft:curse".into()];
        let old = vec!["demo:old".into(), "minecraft:curse".into()];
        reg.set_pack_tags("minecraft:enchantment", old);
        reg.set_pack_tags("minecraft:enchantment", vec!["demo:new".into()]);
        assert_eq!(
            reg.tags("minecraft:enchantment"),
            ["demo:new", "minecraft:curse"]
        );
    }

    #[test]
    fn a_server_cannot_add_completions_without_end() {
        use super::{CustomCompletionAction as Action, modify_custom_completions};
        let mut set = std::collections::BTreeSet::new();
        let many: Vec<String> = (0..20_000).map(|i| i.to_string()).collect();
        modify_custom_completions(&mut set, Action::Add, &many);
        assert_eq!(set.len(), 16_384);
        let long = vec!["x".repeat(3 << 20), "y".repeat(3 << 20)];
        modify_custom_completions(&mut set, Action::Set, &long);
        assert_eq!(set.len(), 1);
    }

    /// A reloaded registry's ids are the game's live field's: an exported
    /// `by_registry` entry for recipes or advancements (vanilla-only lists)
    /// never shadows them, and neither does an entry left empty.
    #[test]
    fn reloaded_registries_keep_the_games_live_ids() {
        let mut export = Registries::default();
        export.by_registry.insert(
            "minecraft:recipe".into(),
            RegistryIds {
                ids: vec!["minecraft:stick".into()],
                tags: Vec::new(),
            },
        );
        export.by_registry.insert(
            "minecraft:advancement".into(),
            RegistryIds {
                ids: vec!["minecraft:story/root".into()],
                tags: Vec::new(),
            },
        );
        let mut reg = Registries {
            recipes: vec!["minecraft:stick".into(), "testpack:hot_iron".into()],
            advancements: vec!["minecraft:story/root".into(), "testpack:custom".into()],
            ..Registries::default()
        };
        reg.fill_from_exported(&export);
        assert_eq!(
            reg.ids("minecraft:recipe"),
            ["minecraft:stick", "testpack:hot_iron"],
            "the export's recipe entry must not hide the packs' recipes"
        );
        assert_eq!(
            reg.ids("minecraft:advancement"),
            ["minecraft:story/root", "testpack:custom"]
        );
        reg.by_registry
            .insert("minecraft:recipe".into(), RegistryIds::default());
        assert_eq!(
            reg.ids("minecraft:recipe"),
            ["minecraft:stick", "testpack:hot_iron"],
            "an empty entry must not shadow the live field"
        );
    }

    #[test]
    fn editing_a_region_catalog_keeps_the_other_command_views_intact() {
        let mut server = Registries::default();
        server.set_enchantment_ids(vec!["minecraft:sharpness".into()]);
        let mut region = server.clone();
        region.set_enchantment_ids(vec!["example:local".into()]);
        assert_eq!(server.ids("minecraft:enchantment"), ["minecraft:sharpness"]);
        assert_eq!(region.ids("minecraft:enchantment"), ["example:local"]);
    }

    /// A content mod's damage type joins vanilla's in the commands' ids, the
    /// export's tags stay, and a second world open lists each type once.
    #[test]
    fn damage_type_ids_take_the_catalogs_types() {
        let export = Registries::from_export(&serde_json::json!({
            "by_registry": {"minecraft:damage_type": {
                "ids": ["minecraft:fall", "minecraft:magic"],
                "tags": ["minecraft:is_fall"],
            }},
        }));
        let mut reg = Registries {
            damage_types: vec![
                "minecraft:magic".into(),
                "example:test".into(),
                "minecraft:fall".into(),
            ],
            ..Registries::default()
        };
        reg.fill_from_exported(&export);
        assert_eq!(
            reg.ids("minecraft:damage_type"),
            ["minecraft:fall", "minecraft:magic"],
            "the export alone lists vanilla's types"
        );
        for _ in 0..2 {
            reg.sync_damage_type_ids();
            assert_eq!(
                reg.ids("minecraft:damage_type"),
                ["example:test", "minecraft:fall", "minecraft:magic"]
            );
            assert_eq!(reg.tags("minecraft:damage_type"), ["minecraft:is_fall"]);
        }
        // The next world, without the pack: its type is no longer accepted.
        reg.damage_types = vec!["minecraft:fall".into(), "minecraft:magic".into()];
        reg.sync_damage_type_ids();
        assert_eq!(
            reg.ids("minecraft:damage_type"),
            ["minecraft:fall", "minecraft:magic"]
        );
        // A world's first open lists its types before the export is read.
        let mut first = Registries {
            damage_types: reg.damage_types.clone(),
            ..Registries::default()
        };
        first.sync_damage_type_ids();
        first.fill_from_exported(&export);
        assert_eq!(first.tags("minecraft:damage_type"), ["minecraft:is_fall"]);
    }
}
