//! Banner patterns: the `banner_pattern` registry and its tags, the
//! `banner_patterns` layers carried by banner items, shields and placed
//! banners, and the loom rules of `LoomMenu` (selectable patterns, the
//! six-layer limit and the result stack).
use crate::{block_entity_render::DYES, items::ItemStack, items::Items};
use horizon_core::{identifier::parse_or_keep, nbt::Tag};
use horizon_world::{loot::PackOverlay, tag_layers::TagLayers};
use serde_json::Value;
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    path::Path,
    sync::Arc,
};

pub use horizon_items::banner_layer::{BannerLayer, PatternRef, layers_from_nbt, layers_to_nbt};

/// Layers a loom may stack on a banner (`LoomMenu`'s `hasMaxPatterns`).
pub const MAX_LAYERS: usize = 6;

/// One `banner_pattern` registry entry.
#[derive(Clone, Debug)]
pub struct Pattern {
    pub id: Arc<str>,
    /// `asset_id` path, the texture under `entity/banner` and `entity/shield`.
    pub asset: String,
    /// Pre-formatted `entity/banner/{asset}` sprite key for zero-alloc per-frame banner rendering.
    banner_texture: String,
    pub translation_key: String,
}

/// The pattern registry, its tags and the item components the loom reads.
#[derive(Clone, Default)]
pub struct Banners {
    patterns: Vec<Pattern>,
    /// `Pattern::id` -> index in `patterns` for O(1) lookup.
    by_id: HashMap<Arc<str>, usize>,
    /// Item -> `dye` component.
    dyes: HashMap<Arc<str>, Arc<str>>,
    /// Unbound `provides_banner_patterns` ids and #tags, so a server tag
    /// replacement also changes the choices for an unpatched pattern item.
    provided: HashMap<Arc<str>, Vec<Arc<str>>>,
    /// Banner-pattern tag id -> its members, for a component that names a tag.
    pattern_tags: HashMap<String, Vec<Arc<str>>>,
}

/// `Identifier.parse`: an id or tag with an empty namespace is `minecraft`'s.
fn namespaced(id: &str) -> String {
    parse_or_keep(id)
}

/// `MaterialMapper.apply`: `minecraft:<path>` becomes `entity/<dir>/<path>`,
/// while `<ns>:<path>` keeps its namespace as `<ns>:entity/<dir>/<path>`.
fn sprite_key(directory: &str, asset: &str) -> String {
    match asset.split_once(':') {
        Some(("minecraft", path)) => format!("entity/{directory}/{path}"),
        Some((ns, path)) => format!("{ns}:entity/{directory}/{path}"),
        None => format!("entity/{directory}/{asset}"),
    }
}

fn parse_pattern(id: &str, v: &Value) -> Pattern {
    let fallback_asset = id.strip_prefix("minecraft:").unwrap_or(id);
    let asset = v["asset_id"]
        .as_str()
        .unwrap_or(fallback_asset)
        .strip_prefix("minecraft:")
        .unwrap_or_else(|| v["asset_id"].as_str().unwrap_or(fallback_asset))
        .to_owned();
    let banner_texture = sprite_key("banner", &asset);
    Pattern {
        id: Arc::from(id),
        asset,
        banner_texture,
        translation_key: v["translation_key"].as_str().unwrap_or_default().to_owned(),
    }
}

impl Banners {
    pub fn load(root: &Path, defaults: &horizon_world::item_defaults::ItemDefaults) -> Self {
        Self::load_with_overlay(root, &PackOverlay::NONE, defaults)
    }

    /// Load the `banner_pattern` registry and its tags from `root`, merging
    /// staged data pack definitions and tags from `overlay` on top.
    pub fn load_with_overlay(
        root: &Path,
        overlay: &PackOverlay,
        defaults: &horizon_world::item_defaults::ItemDefaults,
    ) -> Self {
        let mut banners = Self::default();
        let data_dir = root.join("data");
        let namespaces = horizon_world::json_folder::namespaces(&data_dir);
        // The pack winner for an id replaces the prepared definition even
        // when its conditions reject it (`allows_id` below): selecting the
        // winner first keeps a rejected override from leaving the prepared
        // pattern registered, as registry synchronization does.
        let overlay_winners: HashSet<String> = overlay
            .kind("banner_pattern")
            .map(|(id, _)| namespaced(id))
            .collect();

        for namespace in &namespaces {
            let dir = data_dir.join(namespace).join("banner_pattern");
            let Ok(folder) = horizon_world::json_folder::read(&dir) else {
                continue;
            };
            for file in &folder.files {
                if overlay.hides(namespace, &format!("banner_pattern/{}.json", file.name)) {
                    continue;
                }
                let Ok(bytes) = file.bytes() else {
                    continue;
                };
                let Ok(v) = serde_json::from_slice::<Value>(bytes) else {
                    continue;
                };
                let id = format!("{namespace}:{}", file.name);
                if overlay_winners.contains(&id) {
                    continue;
                }
                if !overlay.conditions.allows_id(&v, "banner_pattern", &id) {
                    continue;
                }
                banners.insert_pattern(parse_pattern(&id, &v));
            }
        }

        for (id, files) in overlay.kind("banner_pattern") {
            let Ok(v) = serde_json::from_slice::<Value>(PackOverlay::top(files)) else {
                continue;
            };
            let id = namespaced(id);
            if !overlay.conditions.allows_id(&v, "banner_pattern", &id) {
                continue;
            }
            banners.insert_pattern(parse_pattern(&id, &v));
        }

        let mut raw_tags: HashMap<String, TagLayers> = HashMap::new();
        for namespace in &namespaces {
            let dir = data_dir.join(namespace).join("tags/banner_pattern");
            let Ok(folder) = horizon_world::json_folder::read(&dir) else {
                continue;
            };
            for file in &folder.files {
                if overlay.hides(
                    namespace,
                    &format!("tags/banner_pattern/{}.json", file.name),
                ) {
                    continue;
                }
                let Ok(bytes) = file.bytes() else {
                    continue;
                };
                let Ok(v) = serde_json::from_slice::<Value>(bytes) else {
                    continue;
                };
                raw_tags.insert(
                    format!("{namespace}:{}", file.name),
                    TagLayers::from_file(&v),
                );
            }
        }
        for (id, files) in overlay.tag_kind("banner_pattern") {
            for bytes in files {
                let Ok(v) = serde_json::from_slice::<Value>(bytes) else {
                    continue;
                };
                raw_tags.entry(id.clone()).or_default().push(&v);
            }
        }

        for (tag, members) in TagLayers::resolve_all(raw_tags, |id| banners.by_id.contains_key(id))
        {
            banners
                .pattern_tags
                .insert(tag, members.into_iter().map(Arc::<str>::from).collect());
        }

        for (item, c) in defaults.entries() {
            let id: Arc<str> = Arc::from(item.as_str());
            if let Some(dye) = c["minecraft:dye"].as_str() {
                banners.dyes.insert(id.clone(), Arc::from(dye));
            }
            match &c["minecraft:provides_banner_patterns"] {
                Value::String(tag) => {
                    banners.provided.insert(id, vec![Arc::from(tag.as_str())]);
                }
                Value::Array(list) => {
                    let patterns = list
                        .iter()
                        .filter_map(Value::as_str)
                        .map(Arc::from)
                        .collect();
                    banners.provided.insert(id, patterns);
                }
                _ => {}
            }
        }
        banners
    }

    fn insert_pattern(&mut self, pattern: Pattern) {
        if let Some(&index) = self.by_id.get(pattern.id.as_ref()) {
            self.patterns[index] = pattern;
        } else {
            let index = self.patterns.len();
            self.by_id.insert(pattern.id.clone(), index);
            self.patterns.push(pattern);
        }
    }

    /// `RegistryDataCollector`: use the server's registry order for tag ids.
    /// Only known-pack entries sent without data use the local definition.
    pub fn synced(&self, registries: &horizon_protocol::registry::Dynamic) -> Option<Self> {
        const KEY: &str = "minecraft:banner_pattern";
        let entries = registries.registries.get(KEY)?;
        let mut banners = Self {
            dyes: self.dyes.clone(),
            provided: self.provided.clone(),
            ..Self::default()
        };
        for (name, data) in entries {
            let pattern = match data {
                Some(data) => parse_pattern(name, &crate::scoreboard::tag_to_json(data)),
                None => {
                    let Some(pattern) = self.pattern(name) else {
                        continue;
                    };
                    pattern.clone()
                }
            };
            banners.insert_pattern(pattern);
        }
        if let Some(tags) = registries.tags.get(KEY) {
            for (tag, ids) in tags {
                let members = ids
                    .iter()
                    .filter_map(|&id| entries.get(id as usize))
                    .filter_map(|(name, _)| banners.pattern(name))
                    .map(|pattern| pattern.id.clone())
                    .collect();
                banners.pattern_tags.insert(tag.clone(), members);
            }
        }
        Some(banners)
    }

    pub fn pattern(&self, id: &str) -> Option<&Pattern> {
        let index = if id.contains(':') && !id.starts_with(':') {
            self.by_id.get(id)
        } else {
            self.by_id.get(namespaced(id).as_str())
        };
        index.and_then(|&index| self.patterns.get(index))
    }
    /// `Sheets.getBannerSprite` texture name of a pattern, borrowing the pre-formatted
    /// sprite key for registered patterns without heap allocation.
    pub fn banner_texture_cow(&self, id: &str) -> Cow<'_, str> {
        match self.pattern(id) {
            Some(p) => Cow::Borrowed(&p.banner_texture),
            None => Cow::Owned(sprite_key("banner", id)),
        }
    }
    /// `Sheets.getBannerSprite` texture name of a pattern.
    pub fn banner_texture(&self, id: &str) -> String {
        self.banner_texture_cow(id).into_owned()
    }
    /// `Sheets.getShieldSprite` texture name of a pattern.
    pub fn shield_texture(&self, id: &str) -> String {
        match self.pattern(id) {
            Some(p) => sprite_key("shield", &p.asset),
            None => sprite_key("shield", id),
        }
    }
    /// `Sheets.getBannerSprite` texture name of a layer: borrows the pre-formatted
    /// sprite key for registered pattern ids; direct inline holders format their `asset_id`.
    pub fn layer_texture_cow(&self, layer: &BannerLayer) -> Cow<'_, str> {
        match &layer.pattern {
            PatternRef::Id(id) => self.banner_texture_cow(id),
            PatternRef::Inline { asset, .. } => Cow::Owned(sprite_key("banner", asset)),
        }
    }
    /// `Sheets.getBannerSprite` texture name of a layer: a direct holder names
    /// its own `asset_id`.
    pub fn layer_texture(&self, layer: &BannerLayer) -> String {
        self.layer_texture_cow(layer).into_owned()
    }
    /// `BannerPatternLayers.Layer.description` translation key.
    pub fn layer_key(&self, layer: &BannerLayer) -> String {
        let base = match &layer.pattern {
            PatternRef::Inline {
                translation_key, ..
            } => translation_key.to_string(),
            PatternRef::Id(id) => self.pattern(id).map_or_else(
                || {
                    format!(
                        "block.minecraft.banner.{}",
                        id.trim_start_matches("minecraft:")
                    )
                },
                |p| p.translation_key.clone(),
            ),
        };
        format!("{base}.{}", layer.color)
    }
    /// `LoomMenu.isDyeItem`: the dye colour of a loom dye.
    pub fn loom_dye(&self, items: &Items, stack: &ItemStack) -> Option<Arc<str>> {
        if !items
            .item_tags
            .get("minecraft:loom_dyes")
            .is_some_and(|t| t.contains(&*stack.item))
        {
            return None;
        }
        let data = stack.data();
        if data.is_some_and(|d| d.other("!minecraft:dye").is_some()) {
            return None;
        }
        if let Some(Tag::String(color)) = data.and_then(|d| d.other("minecraft:dye")) {
            return Some(Arc::from(
                color.to_string_lossy().trim_start_matches("minecraft:"),
            ));
        }
        self.dyes.get(&stack.item).cloned()
    }
    /// `LoomMenu.isPatternItem`: the item tag and a present
    /// `provides_banner_patterns` component (the stack's, else the item's).
    pub fn is_pattern_item(&self, items: &Items, stack: &ItemStack) -> bool {
        if !items
            .item_tags
            .get("minecraft:loom_patterns")
            .is_some_and(|t| t.contains(&*stack.item))
        {
            return false;
        }
        let data = stack.data();
        if data.is_some_and(|d| d.other("!minecraft:provides_banner_patterns").is_some()) {
            return false;
        }
        data.is_some_and(|d| d.other("minecraft:provides_banner_patterns").is_some())
            || self.provided.contains_key(&stack.item)
    }
    /// `LoomMenu.getSelectablePatterns`.
    pub fn selectable(&self, pattern_item: Option<&ItemStack>) -> Vec<Arc<str>> {
        match pattern_item {
            None => self
                .pattern_tags
                .get("minecraft:no_item_required")
                .cloned()
                .unwrap_or_default(),
            Some(stack) => {
                let data = stack.data();
                if data.is_some_and(|d| d.other("!minecraft:provides_banner_patterns").is_some()) {
                    return Vec::new();
                }
                match data.and_then(|d| d.other("minecraft:provides_banner_patterns")) {
                    Some(tag) => self.provides(tag),
                    None => {
                        let mut choices = Vec::new();
                        for value in self.provided.get(&stack.item).into_iter().flatten() {
                            self.extend_choices(&mut choices, value);
                        }
                        choices
                    }
                }
            }
        }
    }
    /// A `provides_banner_patterns` value: a pattern id, a tag, or a list of
    /// either (`HolderSet`'s saved forms).
    fn provides(&self, tag: &Tag) -> Vec<Arc<str>> {
        let mut choices = Vec::new();
        match tag {
            Tag::String(value) => self.extend_choices(&mut choices, &value.to_string_lossy()),
            Tag::List(values) => {
                for value in values {
                    if let Tag::String(value) = value {
                        self.extend_choices(&mut choices, &value.to_string_lossy());
                    }
                }
            }
            _ => {}
        }
        choices
    }
    fn extend_choices(&self, choices: &mut Vec<Arc<str>>, value: &str) {
        if let Some(tag) = value.strip_prefix('#') {
            let key = (!tag.contains(':') || tag.starts_with(':')).then(|| namespaced(tag));
            if let Some(members) = self.pattern_tags.get(key.as_deref().unwrap_or(tag)) {
                choices.extend_from_slice(members);
            }
        } else if let Some(pattern) = self.pattern(value) {
            choices.push(pattern.id.clone());
        }
    }
}

/// `BannerItem`: a banner's dye colour from its item id.
pub fn banner_color(item: &str) -> Option<&'static str> {
    let name = item.strip_prefix("minecraft:")?.strip_suffix("_banner")?;
    DYES.iter().map(|d| d.0).find(|d| *d == name)
}
/// `DyeColor.getTextureDiffuseColor` (RGB) by dye name, as the resource
/// packs draw it (`pack_palette`): banner layers, banner and shield items and the
/// loom follow a pack's dye colours as the banner base does.
pub fn dye_rgb(name: &str) -> u32 {
    DYES.iter()
        .position(|d| d.0 == name)
        .map_or(0xFFFFFF, crate::pack_palette::diffuse)
}
/// The layers of a banner or shield stack.
pub fn layers(stack: &ItemStack) -> &[BannerLayer] {
    stack.data().map_or(&[], |d| &d.banner_patterns)
}
/// The ominous banner's component patch hides its pattern tooltip.
pub fn tooltip_layers(stack: &ItemStack) -> &[BannerLayer] {
    if stack.data().is_some_and(|d| d.ominous_banner) {
        &[]
    } else {
        layers(stack)
    }
}
/// `LoomMenu.setupResultSlot`: one banner with the pattern added in the dye colour.
pub fn loom_result(banner: &ItemStack, dye: &str, pattern: &str) -> ItemStack {
    let mut result = ItemStack {
        count: 1,
        ..banner.clone()
    };
    result
        .data_mut()
        .banner_patterns
        .push(BannerLayer::new(pattern, dye));
    result
}
/// Whether the banner already carries the loom's limit.
pub fn has_max_layers(banner: &ItemStack) -> bool {
    layers(banner).len() >= MAX_LAYERS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn banners() -> Banners {
        let mut b = Banners::default();
        b.pattern_tags.insert(
            "minecraft:no_item_required".into(),
            vec![Arc::from("minecraft:stripe_top")],
        );
        b.pattern_tags.insert(
            "minecraft:pattern_item/flower".into(),
            vec![Arc::from("minecraft:flower")],
        );
        b.provided.insert(
            Arc::from("minecraft:flower_banner_pattern"),
            vec![Arc::from("#minecraft:pattern_item/flower")],
        );
        b
    }
    #[test]
    fn selectable_follow_the_pattern_item() {
        let mut b = banners();
        b.insert_pattern(parse_pattern("minecraft:flower", &serde_json::json!({})));
        assert_eq!(b.selectable(None).len(), 1);
        let item = ItemStack::new("minecraft:flower_banner_pattern", 1);
        assert_eq!(&*b.selectable(Some(&item))[0], "minecraft:flower");

        // A leading colon names the default namespace, as `Identifier.parse` reads it.
        b.provided.insert(
            Arc::from("minecraft:flower_banner_pattern"),
            vec![Arc::from("#:pattern_item/flower")],
        );
        assert_eq!(b.selectable(Some(&item)), [Arc::from("minecraft:flower")]);
        b.provided.insert(
            Arc::from("minecraft:flower_banner_pattern"),
            vec![Arc::from(":flower")],
        );
        assert_eq!(b.selectable(Some(&item)), [Arc::from("minecraft:flower")]);
    }
    #[test]
    fn prepared_dye_component() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/horizon-client")
            .join(horizon_core::VANILLA_VERSION);
        if !root.join("items.json").exists() {
            return;
        }
        let defaults = horizon_world::item_defaults::shared(&root).unwrap();
        let items =
            Items::tags_only(&root, &horizon_world::loot::PackOverlay::NONE, &defaults).unwrap();
        let b = Banners::load(&root, &defaults);
        let mut dye = ItemStack::new("minecraft:white_dye", 1);
        assert_eq!(&*b.loom_dye(&items, &dye).unwrap(), "white");
        dye.data_mut()
            .set_other("minecraft:dye", Some(Tag::String("red".into())));
        assert_eq!(&*b.loom_dye(&items, &dye).unwrap(), "red");
        dye.data_mut().set_other(
            "!minecraft:dye",
            Some(Tag::compound(Vec::<(&str, Tag)>::new())),
        );
        assert!(b.loom_dye(&items, &dye).is_none());
    }
    #[test]
    fn prepared_pattern_component_presence() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/horizon-client")
            .join(horizon_core::VANILLA_VERSION);
        if !root.join("items.json").exists() {
            return;
        }
        let defaults = horizon_world::item_defaults::shared(&root).unwrap();
        let items =
            Items::tags_only(&root, &horizon_world::loot::PackOverlay::NONE, &defaults).unwrap();
        let b = Banners::load(&root, &defaults);
        let mut pattern = ItemStack::new("minecraft:globe_banner_pattern", 1);
        assert!(b.is_pattern_item(&items, &pattern));
        pattern.data_mut().set_other(
            "!minecraft:provides_banner_patterns",
            Some(Tag::compound(Vec::<(&str, Tag)>::new())),
        );
        assert!(!b.is_pattern_item(&items, &pattern));
    }
    #[test]
    fn prepared_pattern_component_selection() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/horizon-client")
            .join(horizon_core::VANILLA_VERSION);
        if !root.join("items.json").exists() {
            return;
        }
        let defaults = horizon_world::item_defaults::shared(&root).unwrap();
        let b = Banners::load(&root, &defaults);
        let mut pattern = ItemStack::new("minecraft:globe_banner_pattern", 1);
        assert_eq!(&*b.selectable(Some(&pattern))[0], "minecraft:globe");
        pattern.data_mut().set_other(
            "minecraft:provides_banner_patterns",
            Some(Tag::List(vec![Tag::String("minecraft:creeper".into())])),
        );
        assert_eq!(&*b.selectable(Some(&pattern))[0], "minecraft:creeper");
        // One id without its namespace, or a tag, as `HolderSet`'s codec reads them.
        pattern.data_mut().set_other(
            "minecraft:provides_banner_patterns",
            Some(Tag::String("creeper".into())),
        );
        assert_eq!(
            b.selectable(Some(&pattern)),
            [Arc::from("minecraft:creeper")]
        );
        pattern.data_mut().set_other(
            "minecraft:provides_banner_patterns",
            Some(Tag::String("#pattern_item/globe".into())),
        );
        assert_eq!(b.selectable(Some(&pattern)), [Arc::from("minecraft:globe")]);
        pattern.data_mut().set_other(
            "!minecraft:provides_banner_patterns",
            Some(Tag::compound(Vec::<(&str, Tag)>::new())),
        );
        assert!(b.selectable(Some(&pattern)).is_empty());
    }
    #[test]
    fn banner_colour_comes_from_the_item() {
        assert_eq!(
            banner_color("minecraft:light_gray_banner"),
            Some("light_gray")
        );
        assert_eq!(banner_color("minecraft:white_banner"), Some("white"));
        assert_eq!(banner_color("minecraft:white_wool"), None);
    }
    #[test]
    fn loom_adds_a_layer_up_to_the_limit() {
        let mut banner = ItemStack::new("minecraft:white_banner", 3);
        for i in 0..MAX_LAYERS {
            assert!(!has_max_layers(&banner));
            banner = loom_result(&banner, "red", "minecraft:cross");
            assert_eq!(banner.count, 1);
            assert_eq!(layers(&banner).len(), i + 1);
        }
        assert!(has_max_layers(&banner));
    }
    #[test]
    fn ominous_banner_hides_tooltip_layers_but_keeps_its_patterns() {
        let mut banner = crate::mobs::raider::ominous_banner();
        (banner.damage, banner.extra) = crate::item_data::decode_components(
            crate::item_data::encode_components(&banner).as_ref(),
        );
        assert_eq!(
            layers(&banner).len(),
            crate::item_data::OMINOUS_LAYERS.len()
        );
        assert!(tooltip_layers(&banner).is_empty());
        banner.data_mut().custom_name =
            Some(horizon_core::nbt::Tag::String("Captain's Standard".into()));
        assert!(tooltip_layers(&banner).is_empty());
        banner.data_mut().ominous_banner = false;
        assert_eq!(tooltip_layers(&banner), layers(&banner));
        assert!(!tooltip_layers(&banner).is_empty());
    }

    #[test]
    fn layers_round_trip_through_nbt() {
        let l = vec![
            BannerLayer::new("minecraft:flower", "red"),
            BannerLayer::new("minecraft:border", "black"),
        ];
        assert_eq!(layers_from_nbt(Some(&layers_to_nbt(&l))), l);
    }

    #[test]
    fn banner_texture_cow_borrows_registered_and_matches_owned() {
        let mut b = Banners::default();
        let id: Arc<str> = Arc::from("minecraft:flower");
        b.by_id.insert(id.clone(), 0);
        b.patterns.push(Pattern {
            id,
            asset: "flower".to_owned(),
            banner_texture: "entity/banner/flower".to_owned(),
            translation_key: "block.minecraft.banner.flower".to_owned(),
        });

        let registered = BannerLayer::new("minecraft:flower", "red");
        let cow = b.layer_texture_cow(&registered);
        assert!(matches!(cow, Cow::Borrowed("entity/banner/flower")));
        assert_eq!(&*cow, b.layer_texture(&registered));

        let fallback = BannerLayer::new("minecraft:custom_pattern", "blue");
        let cow_fallback = b.layer_texture_cow(&fallback);
        assert_eq!(&*cow_fallback, "entity/banner/custom_pattern");
        assert_eq!(&*cow_fallback, b.layer_texture(&fallback));

        let inline = BannerLayer {
            pattern: PatternRef::Inline {
                asset: Arc::from("minecraft:inline_art"),
                translation_key: Arc::from(""),
            },
            color: Arc::from("white"),
        };
        let cow_inline = b.layer_texture_cow(&inline);
        assert_eq!(&*cow_inline, "entity/banner/inline_art");
        assert_eq!(&*cow_inline, b.layer_texture(&inline));
    }

    #[test]
    fn pack_banner_patterns_and_tags_merge_over_prepared_defaults() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-banner-pack-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let root = dir.join("prepared");
        let pack_root = dir.join("pack");
        let write_json = |base: &Path, rel: &str, body: &str| {
            let path = base.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        };

        // Prepared defaults: two vanilla patterns, two vanilla tags, and item defaults.
        write_json(
            &root,
            "items.json",
            r##"{"minecraft:flower_banner_pattern":{"minecraft:provides_banner_patterns":"#minecraft:pattern_item/flower"}}"##,
        );
        write_json(
            &root,
            "data/minecraft/banner_pattern/stripe_top.json",
            r#"{"asset_id":"minecraft:stripe_top","translation_key":"block.minecraft.banner.stripe_top"}"#,
        );
        write_json(
            &root,
            "data/minecraft/banner_pattern/flower.json",
            r#"{"asset_id":"minecraft:flower","translation_key":"block.minecraft.banner.flower"}"#,
        );
        write_json(
            &root,
            "data/minecraft/tags/banner_pattern/no_item_required.json",
            r#"{"values":["minecraft:stripe_top"]}"#,
        );
        write_json(
            &root,
            "data/minecraft/tags/banner_pattern/pattern_item/flower.json",
            r#"{"values":["minecraft:flower"]}"#,
        );

        // Data pack: adds a custom pattern, overrides a vanilla pattern, extends
        // `#minecraft:no_item_required` through a nested pack tag, and replaces
        // `#minecraft:pattern_item/flower` with `replace: true`.
        write_json(
            &pack_root,
            "data/demo/banner_pattern/sun.json",
            r#"{"asset_id":"demo:sun","translation_key":"block.demo.banner.sun"}"#,
        );
        write_json(
            &pack_root,
            "data/minecraft/banner_pattern/stripe_top.json",
            r#"{"asset_id":"demo:fancy_stripe_top","translation_key":"block.demo.banner.fancy_stripe_top"}"#,
        );
        write_json(
            &pack_root,
            "data/demo/tags/banner_pattern/extra.json",
            r#"{"values":["demo:sun"]}"#,
        );
        write_json(
            &pack_root,
            "data/minecraft/tags/banner_pattern/no_item_required.json",
            r##"{"values":["#demo:extra"]}"##,
        );
        write_json(
            &pack_root,
            "data/minecraft/tags/banner_pattern/pattern_item/flower.json",
            r#"{"replace":true,"values":["demo:sun"]}"#,
        );
        // A pack override whose conditions reject it still wins over the
        // prepared definition: `minecraft:flower` must not stay registered.
        write_json(
            &pack_root,
            "data/minecraft/banner_pattern/flower.json",
            r#"{"asset_id":"demo:rejected_flower","translation_key":"block.demo.banner.rejected_flower","neoforge:conditions":[{"type":"neoforge:false"}]}"#,
        );

        let pack = crate::datapack::DataPack::from_source(
            "file/demo".to_owned(),
            crate::resource_source::ResourceSource::directory(pack_root),
        );
        let store = crate::datapack::DataStore::load(&[&pack]);
        let files: Vec<(String, Vec<Vec<u8>>)> = store.files.into_iter().collect();
        let overlay = PackOverlay {
            files: &files,
            hidden: &store.filters,
            ..PackOverlay::NONE
        };
        let defaults = horizon_world::item_defaults::read(&root).unwrap();
        let banners = Banners::load_with_overlay(&root, &overlay, &defaults);

        // Loom offers both the prepared pattern and the pack's nested-tag pattern.
        assert_eq!(
            banners.selectable(None),
            vec![Arc::from("minecraft:stripe_top"), Arc::from("demo:sun")]
        );
        // `replace: true` on the item's tag swaps out the prepared pattern.
        let flower_item = ItemStack::new("minecraft:flower_banner_pattern", 1);
        assert_eq!(
            banners.selectable(Some(&flower_item)),
            vec![Arc::from("demo:sun")]
        );

        // Custom pattern resolves to the pack's banner/shield textures and translation key.
        assert_eq!(banners.banner_texture("demo:sun"), "demo:entity/banner/sun");
        assert!(matches!(
            banners.banner_texture_cow("demo:sun"),
            Cow::Borrowed("demo:entity/banner/sun")
        ));
        assert_eq!(banners.shield_texture("demo:sun"), "demo:entity/shield/sun");
        let sun_layer = BannerLayer::new("demo:sun", "yellow");
        assert_eq!(banners.layer_texture(&sun_layer), "demo:entity/banner/sun");
        assert_eq!(
            banners.layer_key(&sun_layer),
            "block.demo.banner.sun.yellow"
        );

        // Pack override on a prepared pattern wins for textures and translation keys.
        assert_eq!(
            banners.banner_texture("minecraft:stripe_top"),
            "demo:entity/banner/fancy_stripe_top"
        );
        assert_eq!(
            banners.shield_texture("minecraft:stripe_top"),
            "demo:entity/shield/fancy_stripe_top"
        );
        assert_eq!(
            banners.layer_key(&BannerLayer::new("minecraft:stripe_top", "red")),
            "block.demo.banner.fancy_stripe_top.red"
        );

        // The rejected pack winner removed the prepared `flower` definition:
        // no registered pattern, and its texture falls back to the plain path.
        assert!(banners.pattern("minecraft:flower").is_none());
        assert_eq!(
            banners.banner_texture("minecraft:flower"),
            "entity/banner/flower"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn banner_tag_entries_dedupe_and_honor_required() {
        // Vanilla `TagLoader.tryBuildTag` collects into a LinkedHashSet and
        // `TagEntry.build` fails the whole tag on a missing required entry
        // (or nested tag) while skipping a missing optional one; a bare id
        // parses in the minecraft namespace. `TagLayers::resolve_all` is the
        // shared implementation the loader now uses for this.
        let layers = |name: &str, values: serde_json::Value| {
            (
                format!("minecraft:{name}"),
                TagLayers::from_file(&serde_json::json!({"values": values})),
            )
        };
        let raw: HashMap<String, TagLayers> = HashMap::from([
            layers(
                "mixed",
                serde_json::json!(["flower", {"id": "minecraft:flower"}, {"id": "minecraft:missing", "required": false}, "minecraft:creeper", "minecraft:creeper"]),
            ),
            layers(
                "required_missing",
                serde_json::json!([{"id": "minecraft:missing"}, "flower"]),
            ),
            layers("nested", serde_json::json!(["#mixed", "minecraft:creeper"])),
            layers(
                "nested_required_missing",
                serde_json::json!(["#nope", "flower"]),
            ),
            layers(
                "nested_optional_missing",
                serde_json::json!([{"id": "#nope", "required": false}, "flower"]),
            ),
        ]);
        let resolved = TagLayers::resolve_all(raw, |id| {
            ["minecraft:flower", "minecraft:creeper"].contains(&id)
        });
        let get = |name: &str| {
            resolved
                .get(&format!("minecraft:{name}"))
                .cloned()
                .unwrap_or_default()
        };
        assert_eq!(get("mixed"), ["minecraft:flower", "minecraft:creeper"]);
        assert!(get("required_missing").is_empty());
        assert_eq!(get("nested"), ["minecraft:flower", "minecraft:creeper"]);
        assert!(get("nested_required_missing").is_empty());
        assert_eq!(get("nested_optional_missing"), ["minecraft:flower"]);
    }

    #[test]
    fn synced_patterns_and_tags_drive_guest_loom_buttons() {
        let mut base = banners();
        base.insert_pattern(parse_pattern("minecraft:stripe_top", &Value::Null));
        base.insert_pattern(parse_pattern("minecraft:flower", &Value::Null));
        let mut registries = horizon_protocol::registry::Dynamic::default();
        let key = "minecraft:banner_pattern";
        registries.registries.insert(
            key.into(),
            vec![
                (
                    "demo:sun".into(),
                    Some(Tag::compound([
                        ("asset_id", Tag::String("demo:sun".into())),
                        (
                            "translation_key",
                            Tag::String("block.demo.banner.sun".into()),
                        ),
                    ])),
                ),
                (
                    "minecraft:stripe_top".into(),
                    Some(Tag::compound([(
                        "asset_id",
                        Tag::String("demo:fancy_stripe_top".into()),
                    )])),
                ),
            ],
        );
        registries.tags.insert(
            key.into(),
            HashMap::from([
                ("minecraft:no_item_required".into(), vec![1, 0]),
                ("minecraft:pattern_item/flower".into(), vec![0]),
            ]),
        );
        let guest = base.synced(&registries).unwrap();
        let flower = ItemStack::new("minecraft:flower_banner_pattern", 1);
        assert_eq!(guest.selectable(Some(&flower)), [Arc::from("demo:sun")]);
        assert_eq!(
            guest.selectable(None),
            [Arc::from("minecraft:stripe_top"), Arc::from("demo:sun")]
        );
        assert!(guest.pattern("minecraft:flower").is_none());
        assert_eq!(guest.banner_texture("demo:sun"), "demo:entity/banner/sun");
        assert_eq!(
            guest.layer_key(&BannerLayer::new("demo:sun", "yellow")),
            "block.demo.banner.sun.yellow"
        );
        assert_eq!(
            guest.banner_texture("minecraft:stripe_top"),
            "demo:entity/banner/fancy_stripe_top"
        );
        assert_eq!(
            base.banner_texture("minecraft:stripe_top"),
            "entity/banner/stripe_top"
        );
        assert!(base.pattern("demo:sun").is_none());
    }
}
