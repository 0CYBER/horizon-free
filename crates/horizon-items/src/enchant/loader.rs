use super::{
    Cost, DAMAGE_EFFECT_IDS, DamageValueEffect, Definitions, Enchantment, EnchantmentProvider,
    Enchantments, HolderSetBinding, ItemProps, resolve_damage_effects,
};
use horizon_client_core::text::Text;
use horizon_world::{enchantment_ids, tag_layers::TagLayers};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
    sync::Arc,
};

/// The providers vanilla registers in code (`VanillaEnchantmentProviders`),
/// before any data pack file replaces one. Their pool is the
/// `#on_mob_spawn_equipment` tag's timeless members, which the loaded tags
/// replace wholesale when the registry loads; an empty snapshot (tests)
/// keeps the rest.
pub(super) fn vanilla_providers() -> HashMap<String, EnchantmentProvider> {
    use horizon_world::worldgen::value_provider::IntProvider;
    let single = |enchantment: &str, level: i32| EnchantmentProvider::Single {
        enchantment: Arc::from(enchantment),
        level: IntProvider::Constant(level),
    };
    HashMap::from([
        (
            "minecraft:pillager_spawn_crossbow".to_owned(),
            single("minecraft:piercing", 1),
        ),
        (
            "minecraft:raid/pillager_post_wave_3".to_owned(),
            single("minecraft:quick_charge", 1),
        ),
        (
            "minecraft:raid/pillager_post_wave_5".to_owned(),
            single("minecraft:quick_charge", 2),
        ),
        (
            "minecraft:raid/vindicator".to_owned(),
            single("minecraft:sharpness", 1),
        ),
        (
            "minecraft:raid/vindicator_post_wave_5".to_owned(),
            single("minecraft:sharpness", 2),
        ),
        (
            "minecraft:enderman_loot_drop".to_owned(),
            single("minecraft:silk_touch", 1),
        ),
    ])
}

impl Definitions {
    pub(super) fn load(
        root: &Path,
        overlay: &horizon_world::loot::PackOverlay,
        custom_damage: &mut HashMap<Arc<str>, Vec<DamageValueEffect>>,
    ) -> Self {
        let mut entries: BTreeMap<_, _> = crate::items::data_files(root, "enchantment", overlay)
            .into_iter()
            .collect();
        // An entry rejected during registration must not become a valid
        // tag member or a loot option just because its file was present.
        entries.retain(|id, v| {
            match resolve_damage_effects(
                &enchantment_ids::effects(&v["effects"]),
                DAMAGE_EFFECT_IDS.get().map_or(&[], Vec::as_slice),
            ) {
                Ok(Some(nodes)) => {
                    custom_damage.insert(Arc::from(id.as_str()), nodes);
                }
                Ok(None) => {}
                Err(error) => {
                    eprintln!("enchantment {id}: {error}");
                    return false;
                }
            }
            true
        });
        Self {
            entries,
            providers: crate::items::data_files(root, "enchantment_provider", overlay),
        }
    }
}

pub(super) fn string_list(v: &Value) -> Vec<String> {
    match v {
        Value::String(s) => vec![s.clone()],
        Value::Array(a) => a
            .iter()
            .filter_map(|e| e.as_str().map(str::to_owned))
            .collect(),
        _ => vec![],
    }
}
/// `minecraft`'s tags of `registry` under `data` (`data/minecraft`).
fn read_tag_dir(
    data: &Path,
    registry: &str,
    overlay: &horizon_world::loot::PackOverlay,
) -> HashMap<String, TagLayers> {
    read_tag_dir_in(data, "minecraft", registry, overlay)
}
/// The resource root's `data/` namespaces other than `minecraft`, in name
/// order: content mods' files land there (`horizon_client::mod_content`'s
/// overlay), as a data pack's namespaces do in `RegistryDataLoader`.
fn other_namespaces(root: &Path) -> Vec<String> {
    let mut out = horizon_world::json_folder::namespaces(&root.join("data"));
    out.retain(|ns| ns != "minecraft");
    out
}
/// The tag files of `data/<namespace>/tags/<registry>/` (`data` is
/// `data/<namespace>`), less those a pack's filter hides.
fn read_tag_dir_in(
    data: &Path,
    namespace: &str,
    registry: &str,
    overlay: &horizon_world::loot::PackOverlay,
) -> HashMap<String, TagLayers> {
    let Ok(folder) = horizon_world::json_folder::read(&data.join("tags").join(registry)) else {
        return HashMap::new();
    };
    folder
        .files
        .iter()
        .filter(|file| !overlay.hides(namespace, &format!("tags/{registry}/{}.json", file.name)))
        .filter_map(|file| {
            let v = serde_json::from_slice::<Value>(file.bytes().ok()?).ok()?;
            Some((
                format!("{namespace}:{}", file.name),
                TagLayers::from_file(&v),
            ))
        })
        .collect()
}

/// A holder set (`#tag`, one id, or a list of both) resolved against the
/// loaded enchantment tags, in HolderSet order.
fn provider_pool(v: &Value, tags: &HashMap<String, Vec<Arc<str>>>) -> Vec<Arc<str>> {
    let one = |entry: &str, out: &mut Vec<Arc<str>>| {
        if let Some(tag) = entry.strip_prefix('#') {
            if let Some(members) = tags.get(tag) {
                out.extend(members.iter().cloned());
            }
        } else {
            out.push(Arc::from(entry));
        }
    };
    let mut out = Vec::new();
    match v {
        Value::String(id) => one(id, &mut out),
        Value::Array(list) => {
            for entry in list.iter().filter_map(Value::as_str) {
                one(entry, &mut out);
            }
        }
        _ => {}
    }
    out
}
/// One `enchantment_provider` file (`EnchantmentProviderTypes`' codecs);
/// `None` for a file no vanilla type reads, which keeps the registration
/// already there.
fn parse_provider(v: &Value, tags: &HashMap<String, Vec<Arc<str>>>) -> Option<EnchantmentProvider> {
    use horizon_world::worldgen::value_provider::IntProvider;
    let int_provider =
        |field: &str| -> Option<IntProvider> { IntProvider::from_json(&v[field].to_string()).ok() };
    match v["type"].as_str().unwrap_or("") {
        "minecraft:single" => Some(EnchantmentProvider::Single {
            enchantment: Arc::from(v["enchantment"].as_str()?),
            level: int_provider("level")?,
        }),
        "minecraft:by_cost" => Some(EnchantmentProvider::ByCost {
            pool: provider_pool(&v["enchantments"], tags),
            cost: int_provider("cost")?,
        }),
        "minecraft:by_cost_with_difficulty" => Some(EnchantmentProvider::ByCostWithDifficulty {
            pool: provider_pool(&v["enchantments"], tags),
            min_cost: v["min_cost"].as_i64()? as i32,
            max_cost_span: v["max_cost_span"].as_i64()? as i32,
        }),
        _ => None,
    }
}

pub(super) fn description_component(id: &str, description: &Value) -> Text {
    if description.is_null() {
        Text::literal(id.trim_start_matches("minecraft:").replace('_', " "))
    } else {
        horizon_client_core::scoreboard::comp_text(description)
    }
}

/// One registry entry from its definition (`Enchantment.DIRECT_CODEC`).
pub(super) fn parse_entry(
    id: &str,
    v: &Value,
    tags: &HashMap<String, Vec<Arc<str>>>,
    lang: &HashMap<String, String>,
) -> crate::Result<Enchantment> {
    if let Some(field) = ["supported_items", "primary_items", "exclusive_set"]
        .into_iter()
        .find(|field| v[*field].is_object())
    {
        return Err(format!(
            "enchantment {id} {field}: holder-set object has no owning registry binding"
        )
        .into());
    }
    let effects = enchantment_ids::effects(&v["effects"]);
    let native_post_attack = effects["minecraft:post_attack"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter(|(_, e)| {
            e["effect"]["type"].as_str().is_some_and(|k| {
                k.contains(':') && !k.starts_with("minecraft:") && !k.starts_with(':')
            })
        })
        .map(|(i, e)| {
            horizon_core::json_nbt::json_to_tag(&e["effect"]).map(|tag| (i, Arc::new(tag)))
        })
        .collect::<Result<HashMap<_, _>, _>>()
        .map_err(|error| format!("{id}: {error}"))?;
    let exclusive = match &v["exclusive_set"] {
        Value::String(s) if s.starts_with('#') => tags.get(&s[1..]).cloned().unwrap_or_default(),
        other => string_list(other)
            .into_iter()
            .map(|s| Arc::from(s.as_str()))
            .collect(),
    };
    let key = v["description"]["translate"].as_str().unwrap_or("");
    let description_text = description_component(id, &v["description"]);
    let description = lang.get(key).cloned().unwrap_or_else(|| {
        // A data pack's entry may name itself with a literal component
        // rather than a translation key.
        if key.is_empty() && !v["description"].is_null() {
            description_text.plain()
        } else {
            id.trim_start_matches("minecraft:").replace('_', " ")
        }
    });
    Ok(Enchantment {
        native_post_attack,
        id: Arc::from(id),
        description,
        description_key: key.to_owned(),
        description_text,
        max_level: v["max_level"].as_u64().unwrap_or(1) as u32,
        min_level: v["min_level"].as_u64().unwrap_or(1) as u32,
        weight: v["weight"].as_u64().unwrap_or(1) as u32,
        anvil_cost: v["anvil_cost"].as_u64().unwrap_or(0) as u32,
        min_cost: Cost::parse(&v["min_cost"]),
        max_cost: Cost::parse(&v["max_cost"]),
        supported: crate::primary_items::holder_spec_list(&v["supported_items"]),
        primary: v
            .get("primary_items")
            .map(crate::primary_items::holder_spec_list),
        exclusive: exclusive.into_iter().collect(),
        slots: string_list(&v["slots"]),
        effects,
    })
}

impl Enchantments {
    /// Use the same frozen registry and resolved tags as player damage.
    pub fn bind_damage_catalog(&mut self, catalog: &horizon_world::damage_source::Catalog) {
        self.damage_tags = catalog
            .tags()
            .map(|tag| {
                (
                    tag.to_owned(),
                    catalog.tag_members(tag).map(str::to_owned).collect(),
                )
            })
            .collect();
    }
    /// Refuse the load if a mod effect payload cannot be represented as NBT.
    /// Errors identify the enchantment; arbitrary JSON payloads had no prior refusal message.
    pub fn load(
        root: &Path,
        defaults: &horizon_world::item_defaults::ItemDefaults,
    ) -> crate::Result<Self> {
        Self::load_with(root, &horizon_world::loot::PackOverlay::NONE, defaults)
    }
    /// `RegistryDataLoader.load`: load from a resource root; `overlay` (world-pack content
    /// files) overrides definitions and joins enchantment tags in pack order, a
    /// `replace` file dropping the lower sources' (`TagLoader.load`).
    pub fn load_with(
        root: &Path,
        overlay: &horizon_world::loot::PackOverlay,
        defaults: &horizon_world::item_defaults::ItemDefaults,
    ) -> crate::Result<Self> {
        Self::load_with_kept(root, overlay, defaults, None)
    }

    pub(crate) fn load_with_kept(
        root: &Path,
        overlay: &horizon_world::loot::PackOverlay,
        defaults: &horizon_world::item_defaults::ItemDefaults,
        kept: Option<&Self>,
    ) -> crate::Result<Self> {
        let data = root.join("data/minecraft");
        let namespaces = other_namespaces(root);
        let (definitions, custom_damage) = if let Some(open) = kept {
            (open.definitions.clone(), open.custom_damage.clone())
        } else {
            let mut custom_damage = HashMap::new();
            let definitions = Definitions::load(root, overlay, &mut custom_damage);
            (Arc::new(definitions), custom_damage)
        };
        let entries = &definitions.entries;
        let tags = crate::items::load_tag_lists_matching(root, "enchantment", overlay, |id| {
            entries.contains_key(id)
        });
        let binding = entries
            .values()
            .any(HolderSetBinding::needed)
            .then(|| {
                HolderSetBinding::with_tags(
                    root,
                    overlay,
                    defaults,
                    entries.keys().cloned().collect(),
                    tags.clone(),
                )
            })
            .transpose()?;
        let tags: HashMap<String, Vec<Arc<str>>> = tags
            .into_iter()
            .map(|(id, members)| (id, members.into_iter().map(Arc::from).collect()))
            .collect();
        let unordered = |raw| {
            TagLayers::resolve_all(raw, |_| true)
                .into_iter()
                .map(|(id, members)| (id, members.into_iter().collect()))
                .collect::<HashMap<String, HashSet<String>>>()
        };
        // The game's own files less what a pack's filter hides, with the packs' layers over them.
        let entity_tags = crate::items::load_tags(root, "entity_type", overlay)?;
        let damage_tags = match horizon_world::damage_source::Catalog::load(root, overlay) {
            Ok(catalog) => catalog
                .tags()
                .map(|tag| {
                    (
                        tag.to_owned(),
                        catalog.tag_members(tag).map(str::to_owned).collect(),
                    )
                })
                .collect(),
            // Small tools/fixtures may not carry the prepared catalog.
            Err(_) => unordered(read_tag_dir(&data, "damage_type", overlay)),
        };
        let read_lang = |path: &Path| {
            let mut map = HashMap::new();
            if let Ok(b) = horizon_core::prepared_files::read(path) {
                horizon_client_core::lang::read_lang_file(&b, &mut map);
            }
            map
        };
        let mut lang: HashMap<String, String> =
            read_lang(&root.join("assets/minecraft/lang/en_us.json"))
                .into_iter()
                .filter(|(k, _)| {
                    k.starts_with("enchantment.")
                        || k.starts_with("attribute.")
                        || k.starts_with("item.modifiers.")
                        || k.starts_with("effect.")
                        || k.starts_with("item.minecraft.potion")
                        || k.starts_with("item.minecraft.splash_potion")
                        || k.starts_with("item.minecraft.lingering_potion")
                        || k.starts_with("item.minecraft.tipped_arrow")
                        || k.starts_with("item.minecraft.firework_rocket.")
                        || k.starts_with("item.minecraft.firework_star.")
                        || k.starts_with("trim_")
                        || k.starts_with("potion.")
                        || k.starts_with("container.")
                        || k.starts_with("merchant.")
                        || k.starts_with("entity.minecraft.")
                        || k.starts_with("gui.recipebook.")
                        || k.starts_with("gui.togglable_slot")
                        || k.starts_with("block.minecraft.banner.")
                        || k.starts_with("recipe.toast.")
                })
                .collect();
        for ns in &namespaces {
            for (k, v) in read_lang(&root.join("assets").join(ns).join("lang/en_us.json")) {
                if k.starts_with("enchantment.") {
                    lang.entry(k).or_insert(v);
                }
            }
        }
        let mut list = Vec::with_capacity(entries.len());
        for (id, value) in entries {
            // Keep the original holder-set expressions for the next tag reload.
            let mut v = std::borrow::Cow::Borrowed(value);
            if let Some(binding) = &binding
                && HolderSetBinding::needed(value)
            {
                binding.bind(id, v.to_mut())?;
            }
            list.push(parse_entry(id, &v, &tags, &lang)?);
        }
        let index = list
            .iter()
            .enumerate()
            .map(|(i, e)| (e.id.clone(), i))
            .collect();
        let mut props = HashMap::new();
        for (id, c) in defaults.entries() {
            props.insert(
                Arc::from(id.as_str()),
                ItemProps {
                    enchantable: c["minecraft:enchantable"]["value"].as_u64().unwrap_or(0) as u32,
                    repairable: string_list(&c["minecraft:repairable"]["items"]),
                    glint: c["minecraft:enchantment_glint_override"].as_bool(),
                    rarity: c["minecraft:rarity"]
                        .as_str()
                        .unwrap_or("common")
                        .to_owned(),
                    trim_material: c["minecraft:provides_trim_material"]
                        .as_str()
                        .map(str::to_owned),
                    brewing_fuel: c.get("minecraft:brewing_fuel").is_some(),
                },
            );
        }
        // `enchantment_provider` files over vanilla's code registrations,
        // their holder sets resolved against the tags loaded above.
        let mut providers = vanilla_providers();
        for (id, v) in &definitions.providers {
            if let Some(provider) = parse_provider(v, &tags) {
                providers.insert(id.clone(), provider);
            }
        }
        Ok(Self {
            definitions,
            list,
            index,
            custom_damage,
            tags,
            entity_tags,
            damage_tags,
            props,
            lang,
            support_answers: Default::default(),
            primary_answers: Default::default(),
            providers,
        })
    }
    /// The world's original entries, before resolving any holder sets.
    /// Loot binds these same definitions to the current tag snapshot.
    pub fn definitions(&self) -> &BTreeMap<String, Value> {
        &self.definitions.entries
    }

    pub fn get(&self, id: &str) -> Option<&Enchantment> {
        self.index.get(id).map(|&i| &self.list[i])
    }
    /// Apply the definitions sent by registry sync, including data pack
    /// overrides of known ids. Entries sent by name alone are omitted by
    /// the caller and keep their local definitions. With no data, return
    /// `None` so the client can keep using the local table.
    pub fn with_entries<'a>(
        &self,
        entries: impl IntoIterator<Item = (&'a str, &'a Value)>,
    ) -> crate::Result<Option<Self>> {
        self.with_entries_and_tags(entries, None)
    }
    /// Apply synced definitions against the server's enchantment tags from the
    /// same snapshot (`None` keeps this table's tags). Overrides of known ids
    /// that cannot be parsed keep their local definitions instead of aborting
    /// the registry sync; unknown invalid ids still return an error.
    pub fn with_entries_and_tags<'a>(
        &self,
        entries: impl IntoIterator<Item = (&'a str, &'a Value)>,
        tags: Option<HashMap<String, Vec<Arc<str>>>>,
    ) -> crate::Result<Option<Self>> {
        let mut table = tags
            .filter(|server_tags| server_tags != &self.tags)
            .map(|server_tags| {
                let mut t = self.clone();
                t.tags = server_tags;
                t
            });
        for (id, v) in entries {
            let known = self.index.contains_key(id);
            let active_tags = table.as_ref().map_or(&self.tags, |t| &t.tags);
            let e = match parse_entry(id, v, active_tags, &self.lang) {
                Ok(e) => e,
                Err(error) if known => {
                    eprintln!("synced enchantment {id}: {error}; keeping local definition");
                    continue;
                }
                Err(error) => return Err(error),
            };
            let nodes = match resolve_damage_effects(
                &e.effects,
                DAMAGE_EFFECT_IDS.get().map_or(&[], Vec::as_slice),
            ) {
                Ok(nodes) => nodes,
                Err(error) => {
                    eprintln!("synced enchantment {id}: {error}; retaining display definition");
                    None
                }
            };
            let t = table.get_or_insert_with(|| self.clone());
            if let Some(nodes) = nodes {
                t.custom_damage.insert(e.id.clone(), nodes);
            } else {
                t.custom_damage.remove(id);
            }
            if let Some(&index) = t.index.get(id) {
                t.list[index] = e;
            } else {
                t.index.insert(e.id.clone(), t.list.len());
                t.list.push(e);
            }
        }
        Ok(table)
    }
}
