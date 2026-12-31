use super::*;

/// The keys of a minecraft-typed recipe that hold an ingredient: one entry
/// or a list, what `Recipes`, the station tables and the network copy read.
pub(crate) const INGREDIENT_KEYS: [&str; 23] = [
    "ingredient",
    "ingredients",
    "base",
    "addition",
    "template",
    "input",
    "reagent",
    "banner",
    "target",
    "material",
    "dye",
    "source",
    "shell",
    "fuel",
    "star",
    "trail",
    "twinkle",
    "map",
    "back",
    "left",
    "right",
    "front",
    "item",
];
/// The keys whose values are a map of ingredients: a shaped recipe's symbols,
/// a firework star's shapes.
pub(crate) const INGREDIENT_MAPS: [&str; 2] = ["key", "shapes"];

impl PropertyAdditions {
    /// Asks the `recipe_property_sets` hook once. An unknown set key and an
    /// item that is air are logged and skipped.
    pub(super) fn ask(context: &horizon_world::native_load_context::LoadContext) -> Self {
        let mut asked = Vec::new();
        native_hooks::native_recipe_property_sets(context, &mut asked);
        let mut sets = HashMap::<String, HashSet<String>>::new();
        for addition in asked {
            let key = addition
                .set
                .strip_prefix("minecraft:")
                .unwrap_or(&addition.set);
            if !key.contains(':')
                && !crate::lan::recipes::PROPERTY_SETS
                    .iter()
                    .any(|(set, ..)| *set == key)
            {
                log::warn!("recipe_property_sets: unknown set {}", addition.set);
                continue;
            }
            let set = sets.entry(key.to_owned()).or_default();
            for item in addition.items {
                if item == "minecraft:air" {
                    log::warn!("recipe_property_sets: air skipped in {key}");
                } else {
                    set.insert(item);
                }
            }
        }
        Self(sets)
    }
    /// The items mods added to the set `key` (`furnace_input`).
    pub fn get(&self, key: &str) -> Option<&HashSet<String>> {
        self.0.get(key)
    }
    /// Custom sets, with fully qualified keys. Vanilla additions are read by
    /// their owning recipe projections instead.
    pub fn custom(&self) -> impl Iterator<Item = (&str, &HashSet<String>)> {
        self.0
            .iter()
            .filter(|(key, _)| key.contains(':'))
            .map(|(key, items)| (key.as_str(), items))
    }
    /// Whether a mod added `item` to the set `key`.
    pub fn adds(&self, key: &str, item: &str) -> bool {
        self.get(key).is_some_and(|set| set.contains(item))
    }
}
pub(super) fn check_recipe_types<'a>(
    entries: impl IntoIterator<Item = (&'a str, Option<&'a str>)>,
) -> Result<Vec<Option<mod_kinds::Reading>>> {
    let mut readings = Vec::new();
    let mut errors = Vec::new();
    for (name, serializer) in entries {
        match serializer {
            Some(serializer) => match mod_kinds::recipe_type(name, serializer) {
                Ok(reading) => readings.push(Some(reading)),
                Err(err) => errors.push(err),
            },
            None => readings.push(None),
        }
    }
    if errors.is_empty() {
        Ok(readings)
    } else {
        Err(errors.join("\n").into())
    }
}

impl ResolvedSources {
    pub(crate) fn station_recipes(
        &self,
        items: &Items,
    ) -> &[Option<crate::stations::ParsedStationRecipe>] {
        self.stations.get_or_init(|| {
            self.recipes
                .iter()
                .map(|recipe| {
                    crate::stations::ParsedStationRecipe::parse(
                        qualified(&recipe.name),
                        &recipe.resolved,
                        items,
                    )
                })
                .collect()
        })
    }
    /// The recipes under `root` and `overlay`, resolved for `context`'s load.
    /// The pass's context carries the same resources' fluid tags, for the
    /// ingredient hooks' fluid ingredients.
    pub fn load(
        root: &Path,
        overlay: &PackOverlay,
        context: &horizon_world::native_load_context::LoadContext,
    ) -> Result<Self> {
        Self::load_checked(root, overlay, context, Default::default())
    }

    /// Initial load reuses the mod recipes already read and checked for this overlay.
    pub fn load_checked(
        root: &Path,
        overlay: &PackOverlay,
        context: &horizon_world::native_load_context::LoadContext,
        checked: horizon_items::recipe_sources::CheckedRecipes,
    ) -> Result<Self> {
        let context = context.with_fluid_tags(horizon_items::items::fluid_tag_list(root, overlay)?);
        let mut errors = Vec::new();
        let mut files = horizon_items::recipe_sources::collect_checked_as(
            root,
            overlay,
            &mut errors,
            checked,
            shared_file,
        )?;
        files.retain(|(name, file)| {
            let Some(kind) = file["type"].as_str() else {
                errors.push(format!(
                    "recipe {}: missing serializer type",
                    horizon_items::recipe_sources::source_path(name)
                ));
                return false;
            };
            if let Err(error) = mod_kinds::recipe_type(name, kind) {
                errors.push(error);
                return false;
            }
            true
        });
        Self::resolve_checked(files, &context, errors)
    }
    /// `load`, an unreadable recipe folder leaving no recipes.
    pub fn load_or_empty(
        root: &Path,
        overlay: &PackOverlay,
        context: &horizon_world::native_load_context::LoadContext,
    ) -> Self {
        Self::load(root, overlay, context).unwrap_or_else(|e| {
            log::warn!("recipes: could not load recipe sources: {e}");
            Self::default()
        })
    }
    /// `sources` (`recipe_sources::sources`' shape), the hook asked once for
    /// each mod ingredient in the recipes the loader parses (minecraft's own
    /// types; a mod's recipe types are its own to read).
    pub fn resolve(
        sources: Vec<(String, Value)>,
        context: &horizon_world::native_load_context::LoadContext,
    ) -> Result<Self> {
        check_recipe_types(
            sources
                .iter()
                .map(|(name, file)| (name.as_str(), file["type"].as_str())),
        )?;
        let sources = sources
            .into_iter()
            .map(|(name, file)| (name, shared_file(file)))
            .collect();
        Self::resolve_checked(sources, context, Vec::new())
    }

    fn resolve_checked(
        mut sources: Vec<(String, Arc<Value>)>,
        context: &horizon_world::native_load_context::LoadContext,
        errors: Vec<String>,
    ) -> Result<Self> {
        // Every consumer keeps vanilla's resource-file registration order.
        sources.sort_by_cached_key(|(name, _)| registration_key(name));
        let listened = mod_api::__private::listened(mod_api::HookId::Ingredient);
        let recipes = sources
            .into_iter()
            .filter_map(|(name, file)| {
                let mut resolved = (*file).clone();
                let parsed_here = resolved["type"]
                    .as_str()
                    .is_some_and(|t| t.starts_with("minecraft:"));
                // Answers a file carries are forgeries; an unlisted slot
                // would otherwise keep one.
                let mut changed = Ingredient::forget_answers(&mut resolved);
                if parsed_here {
                    for key in INGREDIENT_KEYS {
                        if let Some(slot) = resolved.get_mut(key) {
                            changed |= Ingredient::resolve(slot, context);
                        }
                    }
                    for key in INGREDIENT_MAPS {
                        for slot in resolved
                            .get_mut(key)
                            .and_then(Value::as_object_mut)
                            .into_iter()
                            .flat_map(|map| map.values_mut())
                        {
                            changed |= Ingredient::resolve(slot, context);
                        }
                    }
                }
                if parsed_here {
                    let kinds: Vec<_> = INGREDIENT_KEYS
                        .iter()
                        .filter_map(|key| resolved.get(*key))
                        .chain(
                            INGREDIENT_MAPS
                                .iter()
                                .filter_map(|key| resolved.get(*key)?.as_object())
                                .flat_map(|map| map.values()),
                        )
                        .flat_map(Ingredient::custom_kinds)
                        .collect();
                    if !listened && let Some((kind, _)) = kinds.first() {
                        // No mod answers the `ingredient` hook: the kind is
                        // unregistered, and the whole file fails.
                        log::error!(
                            "recipes: {name} refused: ingredient kind {kind} is not registered by any mod"
                        );
                        return None;
                    }
                    for (kind, _) in kinds.iter().filter(|(_, empty)| *empty) {
                        log::warn!(
                            "recipes: {name}: ingredient kind {kind} matched no items; the recipe cannot be placed"
                        );
                    }
                }
                let resolved = if changed {
                    Arc::new(resolved)
                } else {
                    Arc::clone(&file)
                };
                Some(ResolvedRecipe {
                    name,
                    file,
                    resolved,
                })
            })
            .collect();
        Ok(Self {
            recipes,
            errors,
            property_additions: PropertyAdditions::ask(context),
            ..Self::default()
        })
    }
}

/// The window, server and a reload can all hold different versions of one
/// recipe. Index by content so a changed file doesn't displace a live version.
/// A hash can match several files (for example, 0.0 and -0.0). Check each one.
pub(super) fn shared_file(file: Value) -> Arc<Value> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    type Candidates = Vec<std::sync::Weak<Value>>;
    static FILES: std::sync::Mutex<BTreeMap<u64, Candidates>> =
        std::sync::Mutex::new(BTreeMap::new());
    let mut hash = DefaultHasher::new();
    file.hash(&mut hash);
    let key = hash.finish();
    let mut files = FILES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(held) = files
        .get(&key)
        .into_iter()
        .flatten()
        .filter_map(std::sync::Weak::upgrade)
        .find(|held| same_file(held, &file))
    {
        return held;
    }
    let file = Arc::new(file);
    // Periodically retire entries whose last load has gone away.
    if files.len().is_power_of_two() {
        files.retain(|_, candidates| {
            candidates.retain(|held| held.strong_count() > 0);
            !candidates.is_empty()
        });
    }
    let candidates = files.entry(key).or_insert_with(|| Vec::with_capacity(1));
    candidates.retain(|held| held.strong_count() > 0);
    candidates.push(Arc::downgrade(&file));
    file
}

/// `==`, but telling `0.0` from `-0.0`, which some components refuse.
fn same_file(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            let sign = |n: &serde_json::Number| n.as_f64().map(f64::is_sign_negative);
            x == y && sign(x) == sign(y)
        }
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same_file(x, y))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .zip(y)
                    .all(|((k, x), (l, y))| k == l && same_file(x, y))
        }
        _ => a == b,
    }
}
