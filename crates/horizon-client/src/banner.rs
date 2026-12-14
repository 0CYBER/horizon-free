//! Banner patterns: the `banner_pattern` registry and its tags, the
//! `banner_patterns` layers carried by banner items, shields and placed
//! banners, and the loom rules of `LoomMenu` (selectable patterns, the
//! six-layer limit and the result stack).
use crate::{block_entity_render::DYES, items::ItemStack, items::Items};
use horizon_core::nbt::Tag;
use serde_json::Value;
use std::{borrow::Cow, collections::HashMap, fs, path::Path, sync::Arc};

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
    /// `#minecraft:no_item_required`, in tag order.
    no_item_required: Vec<Arc<str>>,
    /// Item -> `dye` component.
    dyes: HashMap<Arc<str>, Arc<str>>,
    /// Item -> `provides_banner_patterns`, in tag order.
    provided: HashMap<Arc<str>, Vec<Arc<str>>>,
    /// Banner-pattern tag id -> its members, for a component that names a tag.
    pattern_tags: HashMap<String, Vec<Arc<str>>>,
}

/// TagLoader: entries dedupe in order; a missing required entry (or a
/// missing nested tag) drops the whole tag, a missing optional one is
/// skipped. The inner read's None is a tag that failed to build.
fn read_tag(
    root: &Path,
    name: &str,
    depth: u32,
    known: &HashMap<Arc<str>, usize>,
) -> Vec<Arc<str>> {
    read_tag_inner(root, name, depth, known).unwrap_or_default()
}

fn read_tag_inner(
    root: &Path,
    name: &str,
    depth: u32,
    known: &HashMap<Arc<str>, usize>,
) -> Option<Vec<Arc<str>>> {
    if depth > 8 {
        return None;
    }
    let path = root.join(format!(
        "data/minecraft/tags/banner_pattern/{}.json",
        name.trim_start_matches("minecraft:")
    ));
    let v: Value = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    let values = v["values"].as_array()?;
    let mut out: Vec<Arc<str>> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for value in values {
        let (s, required) = match value.as_str() {
            Some(s) => (s, true),
            None => {
                let id = value["id"].as_str()?;
                (id, value["required"].as_bool().unwrap_or(true))
            }
        };
        match s.strip_prefix('#') {
            Some(tag) => match read_tag_inner(root, tag, depth + 1, known) {
                Some(members) => {
                    for member in members {
                        if seen.insert(member.clone()) {
                            out.push(member);
                        }
                    }
                }
                None => {
                    if required {
                        return None;
                    }
                }
            },
            None => {
                // A bare id resolves in the minecraft namespace, like
                // ResourceLocation parsing of vanilla tag entries.
                let normalized: Cow<'_, str> = match s.split_once(':') {
                    Some(_) => Cow::Borrowed(s),
                    None => Cow::Owned(format!("minecraft:{s}")),
                };
                let id: Arc<str> = Arc::from(normalized.as_ref());
                if known.contains_key(&id) {
                    if seen.insert(id.clone()) {
                        out.push(id);
                    }
                } else if required {
                    return None;
                }
            }
        }
    }
    Some(out)
}

impl Banners {
    pub fn load(root: &Path, defaults: &horizon_world::item_defaults::ItemDefaults) -> Self {
        let mut banners = Self::default();
        let mut files: Vec<_> = fs::read_dir(root.join("data/minecraft/banner_pattern"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "json"))
            .collect();
        files.sort();
        for path in files {
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let Some(v) = fs::read(&path)
                .ok()
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            else {
                continue;
            };
            let asset = v["asset_id"]
                .as_str()
                .unwrap_or(stem)
                .trim_start_matches("minecraft:")
                .to_owned();
            let id: Arc<str> = Arc::from(format!("minecraft:{stem}").as_str());
            let banner_texture = format!("entity/banner/{asset}");
            let index = banners.patterns.len();
            banners.by_id.insert(id.clone(), index);
            banners.patterns.push(Pattern {
                id,
                asset,
                banner_texture,
                translation_key: v["translation_key"].as_str().unwrap_or_default().to_owned(),
            });
        }
        banners.no_item_required = read_tag(root, "no_item_required", 0, &banners.by_id);
        // Every tag, `pattern_item/globe` included, for a component naming one.
        let tags = root.join("data/minecraft/tags/banner_pattern");
        let mut dirs = vec![tags.clone()];
        while let Some(dir) = dirs.pop() {
            for path in fs::read_dir(dir)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
            {
                if path.is_dir() {
                    dirs.push(path);
                } else if path.extension().is_some_and(|e| e == "json")
                    && let Some(name) = path
                        .strip_prefix(&tags)
                        .ok()
                        .and_then(|p| p.with_extension("").to_str().map(|s| s.replace('\\', "/")))
                {
                    let members = read_tag(root, &name, 0, &banners.by_id);
                    banners
                        .pattern_tags
                        .insert(format!("minecraft:{name}"), members);
                }
            }
        }
        for (item, c) in defaults.entries() {
            let id: Arc<str> = Arc::from(item.as_str());
            if let Some(dye) = c["minecraft:dye"].as_str() {
                banners.dyes.insert(id.clone(), Arc::from(dye));
            }
            match &c["minecraft:provides_banner_patterns"] {
                Value::String(tag) if tag.starts_with('#') => {
                    banners
                        .provided
                        .insert(id, read_tag(root, &tag[1..], 0, &banners.by_id));
                }
                Value::String(single) => {
                    banners
                        .provided
                        .insert(id, vec![Arc::from(single.as_str())]);
                }
                _ => {}
            }
        }
        banners
    }
    pub fn pattern(&self, id: &str) -> Option<&Pattern> {
        self.by_id
            .get(id)
            .and_then(|&index| self.patterns.get(index))
    }
    /// `Sheets.getBannerSprite` texture name of a pattern, borrowing the pre-formatted
    /// sprite key for registered patterns without heap allocation.
    pub fn banner_texture_cow(&self, id: &str) -> Cow<'_, str> {
        match self.pattern(id) {
            Some(p) => Cow::Borrowed(&p.banner_texture),
            None => Cow::Owned(format!(
                "entity/banner/{}",
                id.trim_start_matches("minecraft:")
            )),
        }
    }
    /// `Sheets.getBannerSprite` texture name of a pattern.
    pub fn banner_texture(&self, id: &str) -> String {
        self.banner_texture_cow(id).into_owned()
    }
    /// `Sheets.getShieldSprite` texture name of a pattern.
    pub fn shield_texture(&self, id: &str) -> String {
        match self.pattern(id) {
            Some(p) => format!("entity/shield/{}", p.asset),
            None => format!("entity/shield/{}", id.trim_start_matches("minecraft:")),
        }
    }
    /// `Sheets.getBannerSprite` texture name of a layer: borrows the pre-formatted
    /// sprite key for registered pattern ids; direct inline holders format their `asset_id`.
    pub fn layer_texture_cow(&self, layer: &BannerLayer) -> Cow<'_, str> {
        match &layer.pattern {
            PatternRef::Id(id) => self.banner_texture_cow(id),
            PatternRef::Inline { asset, .. } => Cow::Owned(format!(
                "entity/banner/{}",
                asset.trim_start_matches("minecraft:")
            )),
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
            None => self.no_item_required.clone(),
            Some(stack) => {
                let data = stack.data();
                if data.is_some_and(|d| d.other("!minecraft:provides_banner_patterns").is_some()) {
                    return Vec::new();
                }
                match data.and_then(|d| d.other("minecraft:provides_banner_patterns")) {
                    Some(tag) => self.provides(tag),
                    None => self.provided.get(&stack.item).cloned().unwrap_or_default(),
                }
            }
        }
    }
    /// A `provides_banner_patterns` value: a pattern id, a tag, or a list of
    /// either (`HolderSet`'s saved forms).
    fn provides(&self, tag: &Tag) -> Vec<Arc<str>> {
        match tag {
            Tag::String(value) => self.provides_one(&value.to_string_lossy()),
            Tag::List(values) => values
                .iter()
                .flat_map(|value| match value {
                    Tag::String(value) => self.provides_one(&value.to_string_lossy()),
                    _ => Vec::new(),
                })
                .collect(),
            _ => Vec::new(),
        }
    }
    fn provides_one(&self, value: &str) -> Vec<Arc<str>> {
        // `Identifier.parse`: an id or tag without a namespace is `minecraft`'s.
        let namespaced = |id: &str| {
            if id.contains(':') {
                id.to_owned()
            } else {
                format!("minecraft:{id}")
            }
        };
        match value.strip_prefix('#') {
            Some(tag) => self
                .pattern_tags
                .get(&namespaced(tag))
                .cloned()
                .unwrap_or_default(),
            None => vec![Arc::from(namespaced(value))],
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
        let mut b = Banners {
            no_item_required: vec![Arc::from("minecraft:stripe_top")],
            ..Default::default()
        };
        b.provided.insert(
            Arc::from("minecraft:flower_banner_pattern"),
            vec![Arc::from("minecraft:flower")],
        );
        b
    }
    #[test]
    fn selectable_follow_the_pattern_item() {
        let b = banners();
        assert_eq!(b.selectable(None).len(), 1);
        let item = ItemStack::new("minecraft:flower_banner_pattern", 1);
        assert_eq!(&*b.selectable(Some(&item))[0], "minecraft:flower");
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
    fn banner_tag_entries_dedupe_and_honor_required() {
        // Vanilla `TagLoader.tryBuildTag` collects into a LinkedHashSet and
        // `TagEntry.build` fails the whole tag on a missing required entry
        // (or nested tag) while skipping a missing optional one; a bare id
        // parses in the minecraft namespace.
        let root = std::env::temp_dir().join(format!("horizon-banner-tag-{}", std::process::id()));
        let dir = root.join("data/minecraft/tags/banner_pattern");
        fs::create_dir_all(&dir).unwrap();
        let write = |name: &str, values: &str| {
            fs::write(
                dir.join(format!("{name}.json")),
                format!("{{\"values\":{values}}}"),
            )
            .unwrap();
        };
        write(
            "mixed",
            r#"["flower",{"id":"minecraft:flower"},{"id":"minecraft:missing","required":false},"minecraft:creeper","minecraft:creeper"]"#,
        );
        write(
            "required_missing",
            r#"[{"id":"minecraft:missing"},"flower"]"#,
        );
        write("nested", r##"["#mixed","minecraft:creeper"]"##);
        write("nested_required_missing", r##"["#nope","flower"]"##);
        write(
            "nested_optional_missing",
            r##"[{"id":"#nope","required":false},"flower"]"##,
        );
        let known: HashMap<Arc<str>, usize> = ["minecraft:flower", "minecraft:creeper"]
            .iter()
            .enumerate()
            .map(|(i, id)| (Arc::from(*id), i))
            .collect();
        let flower: Arc<str> = Arc::from("minecraft:flower");
        let creeper: Arc<str> = Arc::from("minecraft:creeper");
        assert_eq!(
            read_tag(&root, "mixed", 0, &known),
            [flower.clone(), creeper.clone()]
        );
        assert!(read_tag(&root, "required_missing", 0, &known).is_empty());
        assert_eq!(
            read_tag(&root, "nested", 0, &known),
            [flower.clone(), creeper.clone()]
        );
        assert!(read_tag(&root, "nested_required_missing", 0, &known).is_empty());
        assert_eq!(
            read_tag(&root, "nested_optional_missing", 0, &known),
            [flower]
        );
        let _ = fs::remove_dir_all(&root);
    }
}
