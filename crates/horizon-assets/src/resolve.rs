//! Cuboid parent inheritance and texture-slot resolution.
use crate::{
    json::*,
    model::*,
    model_loaders::{LoaderGeometry, LoaderQuad},
    obj::{ObjModel, parse_mtl, parse_obj},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};

pub const MISSING_MODEL: &str = "minecraft:builtin/missing";
/// `ItemModelGenerator.GENERATED_ITEM_MODEL_ID`.
pub const GENERATED_MODEL: &str = "minecraft:builtin/generated";
/// Composite children nest through parents that may name the composite again.
const MAX_LOADER_DEPTH: u8 = 8;
/// Cycle checks scan the parent chain / alias path directly while it is at most this long
/// (vanilla chains are a few steps, and most resolves go no further); past it they switch to
/// a set, so a crafted chain of thousands of slots or parents does not scan per step and go
/// quadratic. The budget alone does not bound that scan: a failed walk is never charged.
const CYCLE_SET_THRESHOLD: usize = 16;
/// What one top-level resolve may copy, in bytes: every model of every parent chain it walks,
/// composite children included, is charged its name, texture slots and `visibility` names before
/// they are copied, and every resolved material its slot and sprite name, [`ENTRY_COST`] each
/// besides their text. Depth alone lets a few files that each name the next one many times fan
/// out exponentially, and an alias copies the sprite it names. A vanilla block model's resolve
/// copies about 2 KB; this leaves room for a composite of hundreds of such children.
pub(crate) const MAX_RESOLVE_WORK: usize = 1 << 20;
/// About what a `String` and its map node take besides their text.
const ENTRY_COST: usize = 32;
fn charge(work: &mut usize, cost: usize) -> Result<()> {
    *work = work.saturating_add(cost);
    if *work > MAX_RESOLVE_WORK {
        return Err(error("model resolves too much texture and composite data"));
    }
    Ok(())
}
fn slot_cost(name: &str, slot: &TextureSlot) -> usize {
    ENTRY_COST
        + name.len()
        + match slot {
            TextureSlot::Reference(target) => target.len(),
            TextureSlot::Material(material) => material.sprite.len(),
        }
}
fn slots_cost(slots: &BTreeMap<String, TextureSlot>) -> usize {
    slots.iter().map(|(k, v)| slot_cost(k, v)).sum()
}
/// Every slot name's effective definition: the child's, else the leaf-most
/// chain model's (`chain` is leaf first), else a fallback's. Built once per
/// resolve, referencing the sources and copying nothing, so each lookup is a
/// map get instead of a rescan of the whole parent chain: that rescan was
/// charged nowhere, so thousands of empty parents times thousands of slots
/// resolving into them escaped [`MAX_RESOLVE_WORK`]. Building it walks each
/// source's slots once, which the chain walk's `model_cost` charges and the
/// fallback / child charges at the top of `resolve_chain` have already paid
/// for, so the work stays proportional to what the budget charges.
fn effective_slots<'a>(
    chain: &'a [Arc<CuboidModel>],
    fallback: &'a BTreeMap<String, TextureSlot>,
    child: Option<&'a BTreeMap<String, TextureSlot>>,
) -> BTreeMap<&'a str, &'a TextureSlot> {
    let mut effective: BTreeMap<&'a str, &'a TextureSlot> = fallback
        .iter()
        .map(|(name, slot)| (name.as_str(), slot))
        .collect();
    // Root first, so a leaf-most definition overwrites its ancestors'.
    for model in chain.iter().rev() {
        effective.extend(
            model
                .textures
                .iter()
                .map(|(name, slot)| (name.as_str(), slot)),
        );
    }
    if let Some(child) = child {
        effective.extend(child.iter().map(|(name, slot)| (name.as_str(), slot)));
    }
    effective
}
/// What resolving through `model` copies of it: its name (`name_len` bytes, charged for the
/// chain's names and the cycle check it replaces, so the budget is unchanged), its parent's
/// name, slots and `visibility` names.
fn model_cost(name_len: usize, model: &CuboidModel) -> usize {
    let names =
        |map: &BTreeMap<String, bool>| -> usize { map.keys().map(|k| ENTRY_COST + k.len()).sum() };
    2 * (ENTRY_COST + name_len)
        + model.parent.as_ref().map_or(0, |p| ENTRY_COST + p.len())
        + slots_cost(&model.textures)
        + names(&model.visibility)
        + match &model.loader {
            Some(Loader::Composite { visibility, .. }) => names(visibility),
            _ => 0,
        }
}

/// Reads asset files that models point at (`namespace:path` is `assets/namespace/path`).
pub trait AssetReader: Send + Sync {
    fn read_text(&self, location: &str) -> Option<String>;
}
/// Decoded models are immutable and their inherited geometry is shared.
pub struct ModelLibrary {
    models: BTreeMap<String, Arc<CuboidModel>>,
    missing: Arc<CuboidModel>,
    assets: Option<Arc<dyn AssetReader>>,
    /// Keyed by obj and mtl override; `None` is a file that failed, already warned about.
    objs: Mutex<BTreeMap<(String, Option<String>), Option<Arc<ObjModel>>>>,
    /// What registered loaders add ([`crate::model_loaders`]).
    loaders: Option<Arc<dyn LoaderGeometry>>,
    /// A registered loader's quads, keyed by the loader data they were asked for.
    loader_quads: Mutex<BTreeMap<(String, usize), Arc<[LoaderQuad]>>>,
    /// Models whose unknown loader was already logged.
    unknown_loaders: Mutex<BTreeSet<String>>,
}
/// What a model's loader adds to its own elements.
#[derive(Clone, Debug)]
pub enum ResolvedLoader {
    /// The shown children, resolved on their own, in order.
    Composite(Vec<ResolvedCuboidModel>),
    Obj {
        /// `None` when the file failed to load.
        model: Option<Arc<ObjModel>>,
        flip_v: bool,
        shade: bool,
        /// Objects the model chain's `visibility` hides.
        hidden: BTreeSet<String>,
    },
    /// `neoforge:empty`: no geometry, though the model's texture slots resolve.
    Empty,
    /// The quads a registered loader's mod answered.
    Registered(Arc<[LoaderQuad]>),
}
#[derive(Clone, Debug)]
pub struct ResolvedCuboidModel {
    pub ambient_occlusion: bool,
    pub gui_light: GuiLight,
    pub display: ItemTransforms,
    pub textures: BTreeMap<String, Material>,
    /// Cyclic and dangling aliases are absent from `textures`.
    pub unresolved_textures: BTreeSet<String>,
    /// NeoForge's `render_type`; the leaf-most model that sets one wins.
    pub render_type: Option<String>,
    /// NeoForge's root `transform`; the leaf-most model that sets one wins.
    pub transform: Option<ModelTransform>,
    geometry: Option<Arc<CuboidModel>>,
    generated: bool,
    missing: bool,
    loader: Option<ResolvedLoader>,
}
impl ResolvedCuboidModel {
    /// Whether this model, a parent or a visible composite child used the missing model.
    pub fn uses_missing_model(&self) -> bool {
        self.missing
    }
    /// Geometry from a custom loader, baked after the elements.
    pub fn loader(&self) -> Option<&ResolvedLoader> {
        self.loader.as_ref()
    }
    /// Whether the top geometry is `builtin/generated`'s layer extrusion
    /// (no model closer to the leaf has elements of its own).
    pub fn uses_item_generator(&self) -> bool {
        self.generated
    }
    pub fn elements(&self) -> &[Option<Element>] {
        self.geometry
            .as_ref()
            .and_then(|m| m.elements.as_deref())
            .unwrap_or(&[])
    }
    /// Native slot lookup strips a single leading '#'. Non-reference names
    /// are still slot names, not direct sprite identifiers.
    pub fn material(&self, slot: &str) -> Result<Option<&Material>> {
        if slot.is_empty() {
            return Err(error("empty texture lookup"));
        }
        Ok(self.textures.get(slot.strip_prefix('#').unwrap_or(slot)))
    }
}
impl ModelLibrary {
    /// A library that also knows `builtin/generated`, the parent of every
    /// flat item model; the native client registers it as a special model.
    pub fn with_item_generator(mut models: BTreeMap<String, CuboidModel>) -> Result<Self> {
        models.insert(GENERATED_MODEL.to_owned(), Self::item_generator_model());
        Self::new(models)
    }
    /// Register the item built-in while reusing already decoded resources.
    pub fn with_shared_item_generator(
        mut models: BTreeMap<String, Arc<CuboidModel>>,
    ) -> Result<Self> {
        models.insert(
            GENERATED_MODEL.to_owned(),
            Arc::new(Self::item_generator_model()),
        );
        Self::from_shared(models)
    }
    fn item_generator_model() -> CuboidModel {
        CuboidModel {
            parent: None,
            loader: None,
            ambient_occlusion: None,
            gui_light: Some(GuiLight::Front),
            textures: BTreeMap::from([(
                "particle".to_owned(),
                TextureSlot::Reference("layer0".to_owned()),
            )]),
            elements: None,
            display: None,
            render_type: None,
            visibility: BTreeMap::new(),
            transform: None,
        }
    }
    pub fn new(models: BTreeMap<String, CuboidModel>) -> Result<Self> {
        Self::from_models(
            models
                .into_iter()
                .map(|(name, model)| (name, Arc::new(model))),
        )
    }
    /// Build an immutable resolution view without copying model geometry.
    pub fn from_shared(models: BTreeMap<String, Arc<CuboidModel>>) -> Result<Self> {
        Self::from_models(models)
    }
    fn from_models(models: impl IntoIterator<Item = (String, Arc<CuboidModel>)>) -> Result<Self> {
        let mut decoded = BTreeMap::new();
        for (name, model) in models {
            if decoded.insert(identifier(&name)?, model).is_some() {
                return Err(error("duplicate normalized model identifier"));
            }
        }
        let missing = Arc::new(missing_model());
        // The native discovery registers this built-in before consulting resources.
        decoded.insert(MISSING_MODEL.to_owned(), missing.clone());
        Ok(Self {
            models: decoded,
            missing,
            assets: None,
            objs: Mutex::default(),
            loaders: None,
            loader_quads: Mutex::default(),
            unknown_loaders: Mutex::default(),
        })
    }
    /// What answers the models whose `loader` a mod registered.
    pub fn with_loaders(mut self, loaders: Arc<dyn LoaderGeometry>) -> Self {
        self.loaders = Some(loaders);
        self
    }
    /// Where `neoforge:obj` models find their files.
    pub fn with_assets(mut self, assets: Arc<dyn AssetReader>) -> Self {
        self.assets = Some(assets);
        self
    }
    /// This library plus `extra` models; an `extra` model replaces a
    /// same-named one, but not the built-in missing and generated models.
    /// Every existing model is shared, not copied.
    pub fn overlaid(&self, extra: BTreeMap<String, CuboidModel>) -> Result<Self> {
        let mut models = self.models.clone();
        let mut added = BTreeSet::new();
        for (name, model) in extra {
            let name = identifier(&name)?;
            if !added.insert(name.clone()) {
                return Err(error("duplicate normalized model identifier"));
            }
            // The built-ins win, as `from_models` keeps `missing` and
            // `with_item_generator` keeps `generated`.
            if name != MISSING_MODEL && name != GENERATED_MODEL {
                models.insert(name, Arc::new(model));
            }
        }
        Ok(Self {
            models,
            missing: Arc::clone(&self.missing),
            assets: self.assets.clone(),
            objs: Mutex::default(),
            loaders: self.loaders.clone(),
            loader_quads: Mutex::default(),
            unknown_loaders: Mutex::default(),
        })
    }
    /// Follow the complete parent chain. A missing resource uses the built-in
    /// model; a cyclic chain is rejected, as native discovery excludes it.
    /// The returned model can outlive this library without copying its elements.
    pub fn resolve(&self, name: &str) -> Result<ResolvedCuboidModel> {
        self.resolve_name(name, None)
    }
    /// Whether `name` and every parent it reaches are models of this library,
    /// with no cycle: `resolve` puts the missing model in for any other.
    pub fn resolves(&self, name: &str) -> bool {
        let Ok(mut name) = identifier(name) else {
            return false;
        };
        let mut visited = BTreeSet::new();
        loop {
            let Some(model) = self.models.get(&name) else {
                return false;
            };
            if !visited.insert(name.clone()) {
                return false;
            }
            match &model.parent {
                Some(parent) => name = parent.clone(),
                None => return true,
            }
        }
    }
    /// `name`'s resolved model with a virtual child in front of it that has
    /// only `textures`: the child's slots win, and `#references` anywhere in
    /// the chain re-bind through them (so `builtin/generated`'s
    /// `particle: #layer0` follows a replaced `layer0`). The child's slots are
    /// taken as given: sprites namespaced, references without their `#`, as
    /// the JSON decoder leaves them. A cyclic chain is an
    /// error, as for `resolve`: a caller wanting the missing model falls
    /// back to it.
    pub fn resolve_with_textures(
        &self,
        name: &str,
        child: &BTreeMap<String, TextureSlot>,
    ) -> Result<ResolvedCuboidModel> {
        self.resolve_name(name, Some(child))
    }
    fn resolve_name(
        &self,
        name: &str,
        child: Option<&BTreeMap<String, TextureSlot>>,
    ) -> Result<ResolvedCuboidModel> {
        let next = Some(identifier(name)?);
        let mut work = 0;
        self.resolve_chain(
            Vec::new(),
            Vec::new(),
            next,
            &BTreeMap::new(),
            child,
            0,
            &mut work,
        )
    }
    /// `chain` and `names` start with models that are not in the library (a
    /// composite child); `next` is the parent to follow. `fallback` slots lose
    /// to any slot the chain defines. `work` is what this top-level resolve has copied so far
    /// ([`MAX_RESOLVE_WORK`]).
    fn resolve_chain(
        &self,
        mut chain: Vec<Arc<CuboidModel>>,
        mut names: Vec<String>,
        mut next: Option<String>,
        fallback: &BTreeMap<String, TextureSlot>,
        child: Option<&BTreeMap<String, TextureSlot>>,
        depth: u8,
        work: &mut usize,
    ) -> Result<ResolvedCuboidModel> {
        if depth > MAX_LOADER_DEPTH {
            return Err(error("composite models nest too deeply"));
        }
        // The inherited and child slots are copied below too. A composite child handed in was
        // charged by its parent before its label and parent name were built.
        charge(work, slots_cost(fallback) + child.map_or(0, slots_cost))?;
        // `names` holds every model already in this chain, so it is the cycle check;
        // past `CYCLE_SET_THRESHOLD` steps a set takes over (see there).
        let mut visited: Option<BTreeSet<String>> = None;
        while let Some(name) = next.take() {
            let model = self.models.get(&name).unwrap_or(&self.missing);
            charge(work, model_cost(name.len(), model))?;
            let cyclic = match &visited {
                Some(visited) => visited.contains(&name),
                None => names.contains(&name),
            };
            if cyclic {
                return Err(error("cyclic model parent"));
            }
            chain.push(Arc::clone(model));
            if let Some(visited) = &mut visited {
                visited.insert(name.clone());
            }
            names.push(name);
            if visited.is_none() && names.len() == CYCLE_SET_THRESHOLD {
                visited = Some(names.iter().cloned().collect());
            }
            next = model.parent.clone();
        }
        let ambient_occlusion = chain
            .iter()
            .find_map(|m| m.ambient_occlusion)
            .unwrap_or(true);
        let gui_light = chain
            .iter()
            .find_map(|m| m.gui_light)
            .unwrap_or(GuiLight::Side);
        let render_type = match chain.iter().find_map(|m| m.render_type.as_deref()) {
            Some(kind) => {
                charge(work, ENTRY_COST + kind.len())?;
                Some(kind.to_owned())
            }
            None => None,
        };
        let transform = chain.iter().find_map(|m| m.transform);
        let geometry = chain.iter().find(|m| m.elements.is_some()).map(Arc::clone);
        let generated = chain
            .iter()
            .zip(&names)
            .find(|(m, name)| m.elements.is_some() || *name == GENERATED_MODEL)
            .is_some_and(|(_, name)| name == GENERATED_MODEL);
        let display = ItemTransforms {
            contexts: std::array::from_fn(|index| {
                chain
                    .iter()
                    .filter_map(|m| m.display.as_ref())
                    .map(|d| &d.contexts[index])
                    .find(|t| **t != DisplayTransform::Inherit)
                    .cloned()
                    .unwrap_or(DisplayTransform::Inherit)
            }),
        };
        // Resolve aliases only after applying every child override. A reference
        // inherited from a parent binds to the child's final slot definition.
        // The effective slots are built once here (see `effective_slots`); the
        // walks below visit their names in sorted order, as the old merged
        // map did, without cloning its keys.
        let effective = effective_slots(&chain, fallback, child);
        let loader = match chain.iter().find_map(|m| m.loader.as_ref()) {
            Some(Loader::Composite {
                children,
                visibility,
            }) => {
                charge(
                    work,
                    effective
                        .iter()
                        .map(|(name, slot)| slot_cost(name, slot))
                        .sum(),
                )?;
                let inherited: BTreeMap<String, TextureSlot> = effective
                    .iter()
                    .map(|(name, slot)| ((*name).to_owned(), (*slot).clone()))
                    .collect();
                // A model closer to the leaf overrides the loader's own map.
                let mut visibility = visibility.clone();
                for model in chain.iter().rev() {
                    visibility.extend(model.visibility.iter().map(|(k, v)| (k.clone(), *v)));
                }
                let mut resolved = Vec::new();
                for (child_name, child_model) in children {
                    if visibility.get(child_name) == Some(&false) {
                        continue;
                    }
                    // The child's label (`<model>#<child>`) and parent name, before building them.
                    let label_len = names[0].len() + 1 + child_name.len();
                    charge(work, model_cost(label_len, child_model))?;
                    resolved.push(self.resolve_chain(
                        vec![Arc::clone(child_model)],
                        vec![format!("{}#{child_name}", names[0])],
                        child_model.parent.clone(),
                        &inherited,
                        None,
                        depth + 1,
                        work,
                    )?);
                }
                Some(ResolvedLoader::Composite(resolved))
            }
            Some(Loader::Obj {
                model,
                flip_v,
                shade_quads,
                mtl_override,
            }) => {
                // Leaf wins: a model closer to the leaf overrides its parents' entries.
                let mut visibility = BTreeMap::new();
                for model in chain.iter().rev() {
                    visibility.extend(model.visibility.iter().map(|(k, v)| (k.clone(), *v)));
                }
                Some(ResolvedLoader::Obj {
                    model: self.load_obj(&names[0], model, mtl_override.as_deref()),
                    flip_v: *flip_v,
                    shade: shade_quads.unwrap_or(true),
                    hidden: visibility
                        .into_iter()
                        .filter(|(_, shown)| !shown)
                        .map(|(name, _)| name)
                        .collect(),
                })
            }
            Some(Loader::Empty) => Some(ResolvedLoader::Empty),
            Some(Loader::Registered { kind, config }) => Some(ResolvedLoader::Registered(
                self.loader_quads(&names[0], kind, config),
            )),
            Some(Loader::Unknown(kind)) => {
                let mut logged = self
                    .unknown_loaders
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if logged.insert(names[0].clone()) {
                    log::error!(
                        "model {}: unknown loader {kind}; only its elements are drawn",
                        names[0]
                    );
                }
                None
            }
            None => None,
        };
        let mut textures = BTreeMap::<String, Material>::new();
        let mut unresolved_textures = BTreeSet::<String>::new();
        // Every slot on a walk keeps its own copy of the material it reaches: charged before the
        // first copy is made.
        let walk_cost = |path: &[&str], material: &Material| -> usize {
            path.iter()
                .map(|name| 2 * ENTRY_COST + name.len() + material.sprite.len())
                .sum()
        };
        for start in effective.keys() {
            let mut current = *start;
            let mut path = Vec::new();
            // Past `CYCLE_SET_THRESHOLD` steps a set takes over from scanning `path`.
            let mut seen: Option<BTreeSet<&str>> = None;
            let material = loop {
                if let Some(material) = textures.get(current) {
                    if path.is_empty() {
                        break Some(None);
                    }
                    charge(work, walk_cost(&path, material))?;
                    break Some(Some(material.clone()));
                }
                if unresolved_textures.contains(current) {
                    break None;
                }
                let cyclic = match &mut seen {
                    Some(seen) => !seen.insert(current),
                    None => path.contains(&current),
                };
                if cyclic {
                    break None;
                }
                let Some(slot) = effective.get(current).copied() else {
                    // Cache the absent target too, not just the path that led
                    // to it, so the unresolved check above ends every later
                    // walk that reaches it a step sooner.
                    unresolved_textures.insert(current.to_owned());
                    break None;
                };
                path.push(current);
                if seen.is_none() && path.len() == CYCLE_SET_THRESHOLD {
                    seen = Some(path.iter().copied().collect());
                }
                match slot {
                    TextureSlot::Reference(target) => current = target,
                    TextureSlot::Material(material) => {
                        charge(work, walk_cost(&path, material))?;
                        break Some(Some(material.clone()));
                    }
                }
            };
            // Cache the entire walk, including failures, so long alias chains
            // and cycles are traversed once rather than once per referencing slot.
            match material {
                // `start` was already resolved by an earlier walk.
                Some(None) => {}
                Some(Some(material)) => {
                    if let Some((last, rest)) = path.split_last() {
                        for name in rest {
                            textures.insert((*name).to_owned(), material.clone());
                        }
                        textures.insert((*last).to_owned(), material);
                    }
                }
                None => {
                    unresolved_textures.extend(path.into_iter().map(str::to_owned));
                }
            }
        }
        // The built-in missing model has no parent, so it always terminates its chain.
        let missing = chain.last().is_some_and(|m| Arc::ptr_eq(m, &self.missing))
            || matches!(&loader, Some(ResolvedLoader::Composite(children))
                if children.iter().any(ResolvedCuboidModel::uses_missing_model));
        Ok(ResolvedCuboidModel {
            ambient_occlusion,
            gui_light,
            display,
            textures,
            unresolved_textures,
            render_type,
            transform,
            geometry,
            generated,
            missing,
            loader,
        })
    }
    /// A registered loader's quads for `config`, asked once per library.
    fn loader_quads(
        &self,
        model: &str,
        kind: &str,
        config: &Arc<serde_json::Value>,
    ) -> Arc<[LoaderQuad]> {
        let key = (model.to_owned(), Arc::as_ptr(config) as usize);
        let cache = self.loader_quads.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(found) = cache.get(&key) {
            return Arc::clone(found);
        }
        drop(cache);
        let quads: Arc<[LoaderQuad]> = match &self.loaders {
            Some(loaders) => loaders.quads(kind, model, config).into(),
            None => Arc::new([]),
        };
        self.loader_quads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, Arc::clone(&quads));
        quads
    }
    /// Parse an obj and its materials once; a failure warns once and yields no geometry.
    fn load_obj(&self, label: &str, model: &str, mtl: Option<&str>) -> Option<Arc<ObjModel>> {
        let key = (model.to_owned(), mtl.map(str::to_owned));
        let mut cache = self.objs.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(found) = cache.get(&key) {
            return found.clone();
        }
        let loaded = self.read_obj(model, mtl);
        if let Err(message) = &loaded {
            log::warn!("Horizon: obj model {label} ({model}): {message}");
        }
        let loaded = loaded.ok().map(Arc::new);
        cache.insert(key, loaded.clone());
        loaded
    }
    fn read_obj(&self, model: &str, mtl: Option<&str>) -> std::result::Result<ObjModel, String> {
        let assets = self.assets.as_ref().ok_or("no asset source")?;
        let text = assets.read_text(model).ok_or("file not found")?;
        let parsed = parse_obj(&text)?;
        let mtl = match (mtl, &parsed.mtllib) {
            (Some(location), _) => Some(location.to_owned()),
            (None, Some(file)) if file.contains(':') => Some(file.clone()),
            (None, Some(file)) => {
                let (namespace, path) = model.split_once(':').unwrap_or(("minecraft", model));
                let directory = path.rsplit_once('/').map_or("", |(dir, _)| dir);
                Some(if directory.is_empty() {
                    format!("{namespace}:{file}")
                } else {
                    format!("{namespace}:{directory}/{file}")
                })
            }
            (None, None) => None,
        };
        let materials = match mtl {
            Some(location) => match assets.read_text(&location) {
                Some(text) => parse_mtl(&text),
                None => {
                    log::warn!("Horizon: obj material file {location} not found");
                    BTreeMap::new()
                }
            },
            None => BTreeMap::new(),
        };
        Ok(ObjModel {
            faces: parsed.faces,
            materials,
        })
    }
}
/// The native missing-model cube uses slot names without a leading '#'.
pub fn missing_model() -> CuboidModel {
    let faces = Direction::ALL
        .into_iter()
        .map(|direction| {
            (
                direction,
                Some(Face {
                    cull: Some(direction),
                    tint_index: -1,
                    texture: "missingno".to_owned(),
                    uv: Some([0.0, 0.0, 16.0, 16.0]),
                    rotation: 0,
                    light_emission: None,
                    neoforge_data: None,
                }),
            )
        })
        .collect();
    CuboidModel {
        parent: None,
        loader: None,
        ambient_occlusion: None,
        gui_light: None,
        elements: Some(vec![Some(Element {
            from: [0.0; 3],
            to: [16.0; 3],
            faces,
            rotation: None,
            shade_direction_override: None,
            light_emission: 0,
            neoforge_data: None,
        })]),
        display: Some(ItemTransforms {
            contexts: std::array::from_fn(|_| DisplayTransform::Inherit),
        }),
        render_type: None,
        textures: BTreeMap::from([
            (
                "particle".to_owned(),
                TextureSlot::Reference("missingno".to_owned()),
            ),
            (
                "missingno".to_owned(),
                TextureSlot::Material(Material {
                    sprite: "minecraft:missingno".to_owned(),
                    force_translucent: false,
                }),
            ),
        ]),
        visibility: BTreeMap::new(),
        transform: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inherited_alias_uses_child_material_and_geometry_outlives_library() {
        let parent = CuboidModel::from_json(r##"{"textures":{"side":"#all","all":"block/stone"},"elements":[{"from":[0,0,0],"to":[16,8,16],"faces":{"up":{"texture":"#side"}}}]}"##).unwrap();
        let child = CuboidModel::from_json(r#"{"parent":"horizon:parent","textures":{"all":{"sprite":"block/glass","force_translucent":true}}}"#).unwrap();
        let library = ModelLibrary::new(BTreeMap::from([
            ("horizon:parent".into(), parent),
            ("horizon:child".into(), child),
        ]))
        .unwrap();
        let model = library.resolve("horizon:child").unwrap();
        drop(library);
        assert_eq!(model.elements()[0].as_ref().unwrap().to, [16.0, 8.0, 16.0]);
        assert_eq!(
            model.material("#side").unwrap().unwrap(),
            &Material {
                sprite: "minecraft:block/glass".into(),
                force_translucent: true
            }
        );
    }
    fn library(models: &[(&str, &str)]) -> ModelLibrary {
        ModelLibrary::with_item_generator(
            models
                .iter()
                .map(|(name, json)| (name.to_string(), CuboidModel::from_json(json).unwrap()))
                .collect(),
        )
        .unwrap()
    }
    const GENERATED: &str = r#"{"parent":"builtin/generated","display":{"ground":{"translation":[0,2,0],"scale":[0.5,0.5,0.5]}}}"#;
    const CIT: &str = "horizon_cit:minecraft/optifine/cit/x";
    #[test]
    fn child_textures_replace_slots_and_rebind_the_generated_particle() {
        let library = library(&[
            ("item/generated", GENERATED),
            (
                "item/stick",
                r#"{"parent":"item/generated","textures":{"layer0":"item/stick"}}"#,
            ),
        ]);
        let child = BTreeMap::from([(
            "layer0".to_owned(),
            TextureSlot::Material(Material {
                sprite: CIT.to_owned(),
                force_translucent: false,
            }),
        )]);
        let model = library.resolve_with_textures("item/stick", &child).unwrap();
        assert!(model.uses_item_generator());
        assert_eq!(model.material("layer0").unwrap().unwrap().sprite, CIT);
        assert_eq!(model.material("particle").unwrap().unwrap().sprite, CIT);
        assert_eq!(
            model.display.contexts[6],
            DisplayTransform::Explicit(Some(ItemTransform {
                rotation: [0.0; 3],
                translation: [0.0, 0.125, 0.0],
                scale: [0.5; 3],
            }))
        );
        // The library itself is untouched.
        let plain = library.resolve("item/stick").unwrap();
        assert_eq!(
            plain.material("particle").unwrap().unwrap().sprite,
            "minecraft:item/stick"
        );
    }
    #[test]
    fn overlaid_models_inherit_from_the_library_and_share_the_rest() {
        let base = library(&[
            ("item/generated", GENERATED),
            (
                "item/handheld",
                r#"{"parent":"item/generated","display":{"thirdperson_righthand":{"rotation":[0,-90,55]}}}"#,
            ),
            (
                "item/stick",
                r#"{"parent":"item/generated","textures":{"layer0":"item/stick"}}"#,
            ),
            (
                "item/apple",
                r#"{"parent":"item/generated","textures":{"layer0":"item/apple"}}"#,
            ),
        ]);
        let cit = format!(r#"{{"parent":"item/handheld","textures":{{"layer0":"{CIT}"}}}}"#);
        let over = base
            .overlaid(BTreeMap::from([
                (CIT.to_owned(), CuboidModel::from_json(&cit).unwrap()),
                (
                    "item/stick".to_owned(),
                    CuboidModel::from_json(
                        r#"{"parent":"item/generated","textures":{"layer0":"item/bone"}}"#,
                    )
                    .unwrap(),
                ),
            ]))
            .unwrap();
        let model = over.resolve(CIT).unwrap();
        assert!(model.uses_item_generator());
        assert_eq!(model.material("particle").unwrap().unwrap().sprite, CIT);
        let DisplayTransform::Explicit(Some(right)) = &model.display.contexts[1] else {
            panic!("handheld's right-hand transform is inherited");
        };
        assert_eq!(right.rotation, [0.0, -90.0, 55.0]);
        let sprite = |l: &ModelLibrary| {
            l.resolve("item/stick").unwrap().textures["layer0"]
                .sprite
                .clone()
        };
        assert_eq!(sprite(&over), "minecraft:item/bone");
        assert_eq!(sprite(&base), "minecraft:item/stick");
        assert!(!base.resolve(CIT).unwrap().uses_item_generator());
        assert!(Arc::ptr_eq(
            &base.models["minecraft:item/apple"],
            &over.models["minecraft:item/apple"]
        ));
    }
    fn material(sprite: &str) -> TextureSlot {
        TextureSlot::Material(Material {
            sprite: sprite.to_owned(),
            force_translucent: false,
        })
    }
    #[test]
    fn child_slots_take_part_in_reference_chains() {
        let library = library(&[
            (
                "item/two",
                r##"{"textures":{"layer0":"#tex","layer1":"item/b","tex":"item/a"}}"##,
            ),
            ("horizon:loop", r#"{"parent":"horizon:loop2"}"#),
            ("horizon:loop2", r#"{"parent":"horizon:loop"}"#),
        ]);
        let child = BTreeMap::from([
            // A base alias binds through a slot only the child sets...
            ("tex".to_owned(), material(CIT)),
            // ...and a child alias through the base's slots.
            (
                "particle".to_owned(),
                TextureSlot::Reference("layer1".to_owned()),
            ),
            // A child alias to itself resolves to nothing, without looping.
            ("self".to_owned(), TextureSlot::Reference("self".to_owned())),
        ]);
        let model = library.resolve_with_textures("item/two", &child).unwrap();
        assert_eq!(model.material("layer0").unwrap().unwrap().sprite, CIT);
        assert_eq!(
            model.material("particle").unwrap().unwrap().sprite,
            "minecraft:item/b"
        );
        assert_eq!(model.material("self").unwrap(), None);
        assert!(model.unresolved_textures.contains("self"));
        // An absent base is the missing cube under the child; a cyclic one an error.
        let absent = library
            .resolve_with_textures("item/absent", &child)
            .unwrap();
        assert_eq!(absent.elements().len(), 1);
        assert!(
            library
                .resolve_with_textures("horizon:loop", &child)
                .is_err()
        );
    }
    #[test]
    fn an_overlay_replaces_parents_but_not_the_built_ins_and_refuses_twins() {
        let base = library(&[
            ("item/generated", GENERATED),
            ("item/handheld", r#"{"parent":"item/generated"}"#),
            (
                "item/sword",
                r#"{"parent":"item/handheld","textures":{"layer0":"item/sword"}}"#,
            ),
        ]);
        let model = |json: &str| CuboidModel::from_json(json).unwrap();
        let over = base
            .overlaid(BTreeMap::from([
                (
                    "item/handheld".to_owned(),
                    model(
                        r#"{"parent":"item/generated","display":{"head":{"rotation":[0,45,0]}}}"#,
                    ),
                ),
                // Neither built-in can be replaced.
                ("builtin/missing".to_owned(), model(r#"{"elements":[]}"#)),
                ("builtin/generated".to_owned(), model("{}")),
            ]))
            .unwrap();
        // The base's sword sees the overlay's parent; the base library does not.
        let head = |l: &ModelLibrary| l.resolve("item/sword").unwrap().display.contexts[4].clone();
        let DisplayTransform::Explicit(Some(rotated)) = head(&over) else {
            panic!("the replaced parent's head transform");
        };
        assert_eq!(rotated.rotation, [0.0, 45.0, 0.0]);
        assert_ne!(head(&base), head(&over));
        // The generator kept: its `particle: #layer0`, which `{}` would drop.
        let sword = over.resolve("item/sword").unwrap();
        assert_eq!(
            sword.material("particle").unwrap().unwrap().sprite,
            "minecraft:item/sword"
        );
        // The missing cube kept, looked up by its own name, not as a fallback.
        let missing = over.resolve("builtin/missing").unwrap();
        assert_eq!(missing.elements().len(), 1);
        // Two spellings of one id.
        let twins = BTreeMap::from([
            ("item/x".to_owned(), model("{}")),
            ("minecraft:item/x".to_owned(), model("{}")),
        ]);
        assert!(base.overlaid(twins).is_err());
    }
    #[test]
    fn aliases_that_copy_a_long_sprite_past_the_budget_are_an_error() {
        // Every alias of `all` holds its own copy of the 64 KiB sprite once resolved.
        let model = |aliases: usize| {
            let mut textures = vec![format!(r#""all":"block/{}""#, "a".repeat(64 << 10))];
            textures.extend((0..aliases).map(|i| format!(r##""a{i}":"#all""##)));
            format!(r#"{{"textures":{{{}}}}}"#, textures.join(","))
        };
        let few = model(4);
        let many = model(32);
        let library = library(&[("block/few", &few), ("block/many", &many)]);
        assert_eq!(library.resolve("block/few").unwrap().textures.len(), 5);
        assert!(library.resolve("block/many").is_err());
    }
    #[test]
    fn composite_children_copying_a_long_render_type_past_the_budget_are_an_error() {
        // Every child of `kind`'s children resolves its own copy of the 64 KiB render type.
        let kind = format!(r#"{{"render_type":"{}"}}"#, "c".repeat(64 << 10));
        let composite = |children: usize| {
            let children: Vec<String> = (0..children)
                .map(|c| format!(r#""c{c}":{{"parent":"block/kind"}}"#))
                .collect();
            format!(
                r#"{{"loader":"neoforge:composite","children":{{{}}}}}"#,
                children.join(",")
            )
        };
        let (few, many) = (composite(4), composite(32));
        let library = library(&[
            ("block/kind", &kind),
            ("block/few", &few),
            ("block/many", &many),
        ]);
        assert!(library.resolve("block/few").is_ok());
        assert!(library.resolve("block/many").is_err());
    }
    #[test]
    fn only_visible_composite_children_propagate_a_missing_parent() {
        let library = library(&[
            ("block/branch", r#"{"parent":"block/absent"}"#),
            (
                "block/base",
                r#"{"loader":"neoforge:composite","children":{"arm":{"parent":"block/branch"}}}"#,
            ),
            (
                "block/hidden",
                r#"{"parent":"block/base","visibility":{"arm":false}}"#,
            ),
        ]);
        assert!(library.resolve("block/base").unwrap().uses_missing_model());
        assert!(
            !library
                .resolve("block/hidden")
                .unwrap()
                .uses_missing_model()
        );
    }
    #[test]
    fn absent_parents_fall_back_but_cycles_invalidate_descendants() {
        let a = CuboidModel::from_json(r#"{"parent":"horizon:b"}"#).unwrap();
        let b = CuboidModel::from_json(r#"{"parent":"horizon:a"}"#).unwrap();
        let child = CuboidModel::from_json(r#"{"parent":"horizon:a","elements":[]}"#).unwrap();
        let library = ModelLibrary::new(BTreeMap::from([
            ("horizon:a".into(), a),
            ("horizon:b".into(), b),
            ("horizon:child".into(), child),
        ]))
        .unwrap();
        assert!(library.resolve("horizon:child").is_err());
        let absent = library.resolve("horizon:absent").unwrap();
        assert_eq!(absent.elements().len(), 1);
        assert_eq!(
            absent.material("particle").unwrap().unwrap().sprite,
            "minecraft:missingno"
        );
    }
    #[test]
    fn parent_chains_crossing_the_cycle_set_threshold_resolve_or_cycle() {
        // Twenty parents deep: past the point where the cycle check swaps
        // its scan of the names so far for a set, both a valid chain and
        // one that cycles back to its first model.
        let build = |cycle: bool| {
            let mut models = BTreeMap::new();
            for i in 0..20 {
                let json = if i < 19 {
                    format!(r#"{{"parent":"horizon:c{}"}}"#, i + 1)
                } else if cycle {
                    r#"{"parent":"horizon:c0"}"#.to_owned()
                } else {
                    r#"{"textures":{"a":"block/a"}}"#.to_owned()
                };
                models.insert(
                    format!("horizon:c{i}"),
                    CuboidModel::from_json(&json).unwrap(),
                );
            }
            ModelLibrary::new(models).unwrap()
        };
        assert!(build(true).resolve("horizon:c0").is_err());
        let valid = build(false).resolve("horizon:c0").unwrap();
        assert_eq!(valid.textures.len(), 1);
        assert_eq!(valid.textures["a"].sprite, "minecraft:block/a");
    }
    #[test]
    fn alias_chains_crossing_the_cycle_set_threshold_resolve_or_cycle() {
        // Twenty alias hops: past the point where a walk swaps its scan of
        // the path so far for a set, both a chain ending in a material and
        // one cycling back to its first slot.
        let model = |cycle: bool| {
            let textures: Vec<String> = (0..20)
                .map(|i| {
                    if i == 19 {
                        if cycle {
                            r##""s19":"#s0""##.to_owned()
                        } else {
                            r#""s19":"block/a""#.to_owned()
                        }
                    } else {
                        format!(r##""s{i}":"#s{}""##, i + 1)
                    }
                })
                .collect();
            format!(r#"{{"textures":{{{}}}}}"#, textures.join(","))
        };
        let (ok, cyclic) = (model(false), model(true));
        let library = library(&[("block/ok", &ok), ("block/cyclic", &cyclic)]);
        let resolved = library.resolve("block/ok").unwrap();
        assert_eq!(resolved.textures.len(), 20);
        assert_eq!(resolved.textures["s0"].sprite, "minecraft:block/a");
        assert_eq!(resolved.textures["s19"].sprite, "minecraft:block/a");
        let cyclic = library.resolve("block/cyclic").unwrap();
        assert!(cyclic.textures.is_empty());
        assert_eq!(cyclic.material("s0").unwrap(), None);
        assert_eq!(cyclic.unresolved_textures.len(), 20);
        assert!(cyclic.unresolved_textures.contains("s0"));
        assert!(cyclic.unresolved_textures.contains("s19"));
    }
    #[test]
    fn absent_alias_targets_are_cached_as_unresolved() {
        // Every slot referencing the same absent target resolves to nothing,
        // and the target itself is cached with them rather than re-walked
        // from each referencing slot.
        let library = library(&[(
            "block/dangling",
            r##"{"textures":{"a":"#z","b":"#z","c":"#a"}}"##,
        )]);
        let model = library.resolve("block/dangling").unwrap();
        assert!(model.textures.is_empty());
        for name in ["a", "b", "c", "z"] {
            assert!(model.unresolved_textures.contains(name), "{name}");
        }
    }
    #[test]
    fn a_model_resolves_only_with_its_whole_parent_chain() {
        let library = library(&[
            ("item/generated", GENERATED),
            (
                "item/stick",
                r#"{"parent":"item/generated","textures":{"layer0":"item/stick"}}"#,
            ),
            ("item/orphan", r#"{"parent":"item/gone"}"#),
            ("item/a", r#"{"parent":"item/b"}"#),
            ("item/b", r#"{"parent":"item/a"}"#),
        ]);
        assert!(library.resolves("item/stick"));
        assert!(library.resolves("minecraft:item/stick"));
        assert!(!library.resolves("item/absent"));
        assert!(!library.resolves("item/orphan"));
        assert!(!library.resolves("item/a"));
        assert!(!library.resolves("Item/Stick"));
    }
    const LIGHTS: &str = r##"{"textures":{"a":"block/a"},"render_type":"minecraft:cutout","elements":[
        {"from":[0,0,0],"to":[16,16,16],"light_emission":4,"neoforge_data":{"block_light":9,"color":-65536,"ambient_occlusion":false},
         "faces":{"north":{"texture":"#a","neoforge_data":{"block_light":2,"sky_light":15,"unknown":1}},
                  "south":{"texture":"#a","light_emission":11},
                  "up":{"texture":"#a"}}}]}"##;
    #[test]
    fn neoforge_data_of_a_face_overrides_its_element_key_by_key() {
        use crate::bake::bake_block_model;
        let library = library(&[("block/lights", LIGHTS)]);
        let model = library.resolve("block/lights").unwrap();
        let quads =
            bake_block_model(&model, crate::bake::BlockModelTransform::new([0; 3], false)).unwrap();
        let by = |d| quads.iter().find(|q| q.facing == d).unwrap();
        let north = by(Direction::North);
        assert_eq!(north.light, [4, 15]);
        assert_eq!(north.color, Some(-65536));
        assert_eq!(north.ambient_occlusion, Some(false));
        assert_eq!(by(Direction::South).light, [11, 11]);
        assert_eq!(by(Direction::South).light_emission, 11);
        assert_eq!(by(Direction::Up).light, [9, 4]);
        assert!(
            quads
                .iter()
                .all(|q| q.render_type == Some(crate::bake::RenderType::Cutout))
        );
    }
    #[test]
    fn vanilla_models_bake_without_extra_face_data() {
        use crate::bake::bake_block_model;
        let library = library(&[(
            "block/plain",
            r##"{"textures":{"a":"block/a"},"elements":[{"from":[0,0,0],"to":[16,16,16],"light_emission":6,"faces":{"up":{"texture":"#a"}}}]}"##,
        )]);
        let model = library.resolve("block/plain").unwrap();
        let quad = &bake_block_model(&model, crate::bake::BlockModelTransform::new([0; 3], false))
            .unwrap()[0];
        assert_eq!((quad.light, quad.light_emission), ([6, 6], 6));
        assert_eq!(
            (quad.color, quad.ambient_occlusion, quad.render_type),
            (None, None, None)
        );
    }
    #[test]
    fn an_unknown_declared_render_type_remains_distinct_from_absent() {
        let json = LIGHTS.replace("minecraft:cutout", "fixture:custom_material");
        let library = library(&[("block/custom", &json)]);
        let model = library.resolve("block/custom").unwrap();
        let quads = crate::bake::bake_block_model(
            &model,
            crate::bake::BlockModelTransform::new([0; 3], false),
        )
        .unwrap();
        assert!(!quads.is_empty());
        assert!(
            quads
                .iter()
                .all(|q| q.render_type == Some(crate::bake::RenderType::Unsupported))
        );
    }
    #[test]
    fn render_type_comes_from_the_leaf_most_model_and_loses_its_prefix() {
        let library = library(&[
            ("block/base", r#"{"render_type":"translucent"}"#),
            ("block/mid", r#"{"parent":"block/base"}"#),
            (
                "block/leaf",
                r#"{"parent":"block/mid","render_type":"minecraft:cutout_mipped"}"#,
            ),
            ("block/bare", r#"{"parent":"block/mid"}"#),
        ]);
        let render = |name| library.resolve(name).unwrap().render_type;
        assert_eq!(render("block/leaf").as_deref(), Some("cutout_mipped"));
        assert_eq!(render("block/bare").as_deref(), Some("translucent"));
        assert_eq!(render("block/absent"), None);
        assert_eq!(
            crate::bake::RenderType::by_name("minecraft:tripwire"),
            Some(crate::bake::RenderType::Tripwire)
        );
        assert_eq!(crate::bake::RenderType::by_name("mod:glow"), None);
    }
    #[test]
    fn neoforge_data_colour_and_legacy_emission_spellings() {
        let model = CuboidModel::from_json(
            r##"{"elements":[{"from":[0,0,0],"to":[1,1,1],"faces":{
                "up":{"texture":"#a","neoforge_data":{"color":"#80FF0000","light_emission":7}},
                "down":{"texture":"#a","neoforge_data":{"color":4294967295,"block_light":99}}}}]}"##,
        )
        .unwrap();
        let elements = model.elements.unwrap();
        let faces = &elements[0].as_ref().unwrap().faces;
        let up = faces[&Direction::Up]
            .as_ref()
            .unwrap()
            .neoforge_data
            .unwrap();
        assert_eq!(
            (up.color, up.block_light, up.sky_light),
            (Some(0x80FF0000u32 as i32), Some(7), Some(7))
        );
        let down = faces[&Direction::Down]
            .as_ref()
            .unwrap()
            .neoforge_data
            .unwrap();
        assert_eq!(
            (down.color, down.block_light, down.sky_light),
            (Some(-1), Some(15), None)
        );
    }
}
