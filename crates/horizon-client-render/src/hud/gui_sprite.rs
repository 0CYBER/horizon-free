use super::{
    HudAtlas, MAX_ATLAS_SIZE, MISSING_SPRITE, PackedImage, Rect, animation_of, decode_resource,
    first_frame, gui_sprite_fits_atlas, is_gui_sprite, walked_minecraft_texture,
};
use crate::resource_source::ResourceSource;
use std::collections::{HashMap, HashSet};

pub(super) struct AtlasSprites {
    pub(super) images: Vec<PackedImage>,
    pub(super) animated: Vec<String>,
    /// Resource texture id overrides for synthetic packed keys (such as `#gui:<id>`).
    pub(super) animated_sources: HashMap<String, String>,
    /// Canonical GUI sprite id -> `Some(packed_key)` or `None` when removed or failed.
    pub(super) gui_sprites: HashMap<String, Option<String>>,
}

/// Sprites the atlas definitions (`atlases/*.json`) add beyond the texture
/// files already packed: generated ones (`paletted_permutations` such as the
/// armour trim sprites, `unstitch` regions), files listed under another id
/// (such as other namespaces' item textures), and `minecraft:gui` entries
/// (including mod-registered sprite sources when `ask_mods` is true).
pub(super) fn atlas_sprites(
    root: &ResourceSource,
    packed: &[PackedImage],
    ask_mods: bool,
) -> AtlasSprites {
    use crate::atlas_sources::{self, SpriteOrigin, unasked};
    let have: HashSet<&str> = packed.iter().map(|i| i.0.as_str()).collect();
    let mut textures = atlas_sources::list_textures(root);
    textures.sort_unstable();
    let mut names: Vec<(String, Vec<(usize, SpriteOrigin)>)> = Vec::new();
    let mut slots = HashMap::new();
    let mut gui_sprites: HashMap<String, Option<String>> = HashMap::new();
    let mut order = 0;
    for (atlas, sources) in atlas_sources::atlases(root) {
        if atlas == "minecraft:gui" {
            let listed = if ask_mods {
                let gui_atlas_id =
                    mod_api::Identifier::parse("minecraft:gui").expect("valid built-in atlas id");
                let mut ask = crate::mod_sprite_sources::ask(&gui_atlas_id);
                atlas_sources::list_with_removed(&sources, &textures, &mut ask)
            } else {
                atlas_sources::list_with_removed(&sources, &textures, &mut unasked)
            };
            for (id, origin) in listed.sprites {
                let walked = atlas_key_of_gui_sprite(&id);
                if let SpriteOrigin::File(texture) = &origin
                    && texture.strip_prefix("minecraft:").unwrap_or(texture) == walked
                {
                    // Walked textures already have logical sizes. The defaults pass only
                    // needs generated sprites and aliases, not another decode of every file.
                    if !ask_mods {
                        continue;
                    }
                    if have.contains(walked.as_str()) {
                        gui_sprites.insert(gui_id(&id).to_owned(), Some(walked));
                        continue;
                    }
                }
                let id_key = gui_id(&id);
                let packed_key = format!("#gui:{id_key}");
                if ask_mods {
                    gui_sprites.insert(id_key.to_owned(), Some(packed_key.clone()));
                }
                let slot = *slots.entry(packed_key.clone()).or_insert_with(|| {
                    names.push((packed_key, Vec::new()));
                    names.len() - 1
                });
                names[slot].1.push((order, origin));
                order += 1;
            }
            for id in listed.removed {
                gui_sprites.entry(gui_id(&id).to_owned()).or_insert(None);
            }
            continue;
        }
        let item_models = atlas == "minecraft:blocks" || atlas == "minecraft:items";
        for (id, origin) in atlas_sources::list(&sources, &textures, &mut unasked) {
            if !item_models && matches!(origin, SpriteOrigin::File(_)) {
                continue;
            }
            let name = id.strip_prefix("minecraft:").unwrap_or(&id).to_owned();
            if have.contains(name.as_str()) {
                continue;
            }
            if let SpriteOrigin::File(texture) = &origin
                && texture.strip_prefix("minecraft:") == Some(name.as_str())
                && walked_minecraft_texture(name.as_str())
            {
                continue;
            }
            let slot = *slots.entry(name.clone()).or_insert_with(|| {
                names.push((name, Vec::new()));
                names.len() - 1
            });
            names[slot].1.push((order, origin));
            order += 1;
        }
    }
    let load = |texture: &str, directory: &str| {
        decode_resource(root, &atlas_sources::texture_resource(texture, directory)).ok()
    };
    let first = |(name, origins): &(String, Vec<(usize, SpriteOrigin)>)| {
        origins.iter().find_map(|(order, origin)| {
            let mut animated_source: Option<Option<String>> = None;
            let image = match origin {
                SpriteOrigin::File(texture) => {
                    let file = atlas_sources::texture_resource(texture, "textures");
                    decode_resource(root, &file).ok().map(|image| {
                        let mcmeta = root.read_to_string(&format!("{file}.mcmeta")).ok();
                        let animation = animation_of(mcmeta.as_deref());
                        if animation.is_some() {
                            let override_src = name.starts_with("#gui:").then(|| texture.clone());
                            animated_source = Some(override_src);
                            first_frame(image, animation.as_ref())
                        } else {
                            image
                        }
                    })
                }
                generated => atlas_sources::generate(generated, &load),
            };
            let (w, h, pixels) = image?;
            let gui = name.starts_with("#gui:")
                || is_gui_sprite(name)
                || matches!(origin, SpriteOrigin::File(texture) if is_gui_sprite(texture));
            if gui && !gui_sprite_fits_atlas(w, h, false) {
                log::warn!("skipped GUI atlas sprite {name}: {w}x{h} cannot fit the shared atlas");
                return None;
            }
            Some((*order, (name.clone(), w, h, pixels), animated_source))
        })
    };
    let mut out: Vec<_> = crate::par::par_map(&names, first)
        .into_iter()
        .flatten()
        .collect();
    out.sort_unstable_by_key(|(order, ..)| *order);
    let mut animated = Vec::new();
    let mut animated_sources = HashMap::new();
    for (_, image, anim) in &out {
        if let Some(src) = anim {
            animated.push(image.0.clone());
            if let Some(src) = src {
                animated_sources.insert(image.0.clone(), src.clone());
            }
        }
    }
    AtlasSprites {
        images: out.into_iter().map(|(_, image, _)| image).collect(),
        animated,
        animated_sources,
        gui_sprites,
    }
}

/// The canonical GUI sprite id: `minecraft:container/slot` and `container/slot` both normalize to
/// `container/slot`, while another namespace keeps its prefix (`mymod:panel`).
pub fn gui_id(id: &str) -> &str {
    id.strip_prefix("minecraft:").unwrap_or(id)
}

/// The packed key of a GUI sprite id: `minecraft:boss_bar/pink_background` is
/// `gui/sprites/boss_bar/pink_background`, another namespace's `ns:gui/sprites/...`.
pub(super) fn atlas_key_of_gui_sprite(id: &str) -> String {
    match id.split_once(':') {
        Some(("minecraft", path)) => format!("gui/sprites/{path}"),
        Some((namespace, path)) => format!("{namespace}:gui/sprites/{path}"),
        None => format!("gui/sprites/{id}"),
    }
}

impl HudAtlas {
    /// Look up a GUI sprite by GUI id, falling back to a pre-formatted `packed_key`
    /// (`gui/sprites/...`) when `minecraft:gui` did not list or remove `sprite`.
    pub(crate) fn gui_sprite_or_packed(&self, sprite: &str, packed_key: &str) -> Option<Rect> {
        match self.gui_sprites.get(gui_id(sprite)) {
            Some(entry) => *entry,
            None => self.sprites.get(packed_key).copied(),
        }
    }
    /// Look up a GUI sprite by GUI id (`container/slot`, `minecraft:container/slot`, or a mod's
    /// `mymod:panel`), respecting additions, replacements, and removals from `minecraft:gui`'s
    /// atlas definition, and falling back to packed sprites (such as dynamic textures, registered
    /// texture atlases, or direct texture paths).
    pub fn gui_lookup(&self, id: &str) -> Option<Rect> {
        let plain = gui_id(id);
        if let Some(entry) = self.gui_sprites.get(plain) {
            return *entry;
        }
        self.sprites
            .get(&atlas_key_of_gui_sprite(id))
            .or_else(|| self.sprites.get(plain))
            .copied()
    }

    /// Removed and failed entries reserve their names too: `gui_lookup` won't fall back.
    pub(super) fn has_gui_sprite(&self, id: &str) -> bool {
        self.gui_sprites.contains_key(gui_id(id))
    }

    /// Shared entry budget for the item renderer's caches (static item states,
    /// baked models, and drawn GUI vertices), derived from [`MAX_ATLAS_SIZE`]
    /// so no item-render cache can outgrow the atlas capacity under churn.
    pub const ITEM_CACHE_CAPACITY: usize = (MAX_ATLAS_SIZE / 2) as usize;

    /// `AtlasGlyphProvider`: the sprite `sprite` of the atlas named `atlas`
    /// (`minecraft:gui` keeps its sprites under `gui/sprites/`), or the missing
    /// sprite when that atlas has none by that name.
    pub fn inline_sprite(&self, atlas: &str, sprite: &str) -> Option<Rect> {
        let plain = gui_id(sprite);
        let gui_atlas = atlas.strip_prefix("minecraft:").unwrap_or(atlas) == "gui";
        if gui_atlas && let Some(entry) = self.gui_sprites.get(plain) {
            return entry.or_else(|| self.sprites.get(MISSING_SPRITE).copied());
        }
        let gui = atlas_key_of_gui_sprite(sprite);
        let (first, second) = if gui_atlas {
            (gui.as_str(), plain)
        } else {
            (plain, gui.as_str())
        };
        self.sprites
            .get(first)
            .or_else(|| self.sprites.get(second))
            .or_else(|| self.sprites.get(MISSING_SPRITE))
            .copied()
    }
    /// `inline_sprite` for an inline atlas object; `None` for any other object.
    pub(super) fn inline_object_sprite(&self, object: &crate::text::InlineObject) -> Option<Rect> {
        match object {
            crate::text::InlineObject::Atlas { atlas, sprite, .. } => {
                self.inline_sprite(atlas, sprite)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resource_source::{Resource, ResourceSource};
    use mod_api::{
        Hooks, Identifier, ModEntry, RegistrationContext, SpriteSourceEvent, SpriteSourceOutput,
    };
    use mod_platform::testing::with_mods;
    use std::collections::BTreeMap;

    fn png(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&color.repeat((width * height) as usize))
            .unwrap();
        bytes
    }

    fn id(text: &str) -> Identifier {
        Identifier::parse(text).unwrap()
    }

    struct GuiSourceMod;

    #[mod_api::__subscriptions]
    impl Hooks for GuiSourceMod {
        fn sprite_source(&self, _: &RegistrationContext, event: &mut SpriteSourceEvent<'_>) {
            if event.source != "guisrc:custom" || *event.atlas != id("minecraft:gui") {
                return;
            }
            event.output.push(SpriteSourceOutput::Pixels {
                sprite: id("guisrc:generated"),
                width: 4,
                height: 6,
                rgba: [10, 20, 30, 255].repeat(24),
            });
            event.output.push(SpriteSourceOutput::Texture {
                sprite: id("guisrc:aliased"),
                texture: id("guisrc:misc/badge"),
            });
            event.output.push(SpriteSourceOutput::Pixels {
                sprite: id("minecraft:container/slot"),
                width: 10,
                height: 12,
                rgba: [200, 100, 50, 255].repeat(120),
            });
            event.output.push(SpriteSourceOutput::Remove {
                sprite: id("minecraft:container/removed"),
            });
        }
    }

    #[test]
    fn gui_atlas_runs_mod_sprite_sources_and_resolves_by_gui_id() {
        crate::mod_sprite_sources::register(vec!["guisrc:custom".into()]);
        let gui_json = r#"{"sources":[
            {"type":"directory","source":"gui/sprites","prefix":""},
            {"type":"guisrc:custom"}
        ]}"#;
        let files = BTreeMap::from([
            (
                "assets/minecraft/atlases/gui.json".into(),
                Resource::bytes(gui_json.as_bytes().to_vec()),
            ),
            (
                "assets/minecraft/textures/gui/sprites/container/slot.png".into(),
                Resource::bytes(png(18, 18, [1, 2, 3, 255])),
            ),
            (
                "assets/minecraft/textures/gui/sprites/container/removed.png".into(),
                Resource::bytes(png(8, 8, [4, 5, 6, 255])),
            ),
            (
                "assets/guisrc/textures/gui/sprites/panel.png".into(),
                Resource::bytes(png(7, 9, [7, 8, 9, 255])),
            ),
            (
                "assets/guisrc/textures/misc/badge.png".into(),
                Resource::bytes(png(5, 3, [9, 8, 7, 255])),
            ),
        ]);
        let source = ResourceSource::indexed(files);
        let mods: mod_api::Mods = vec![ModEntry::new("guisrc", Box::new(GuiSourceMod))].into();
        let atlas = with_mods(mods, || HudAtlas::build(&source).unwrap());

        let generated = atlas
            .gui_lookup("guisrc:generated")
            .expect("generated GUI sprite");
        assert_eq!((generated.w, generated.h), (4, 6));

        let aliased = atlas
            .gui_lookup("guisrc:aliased")
            .expect("aliased GUI sprite");
        assert_eq!((aliased.w, aliased.h), (5, 3));

        let panel = atlas.gui_lookup("guisrc:panel").expect("walked mod sprite");
        assert_eq!((panel.w, panel.h), (7, 9));

        let key = |r: Rect| (r.u0, r.v0, r.u1, r.v1, r.w, r.h);
        // Replaced vanilla sprite resolves under both unqualified and qualified GUI ids.
        let slot = atlas
            .gui_lookup("container/slot")
            .expect("replaced vanilla sprite");
        assert_eq!((slot.w, slot.h), (10, 12));
        assert_eq!(
            atlas.gui_lookup("minecraft:container/slot").map(key),
            Some(key(slot))
        );

        // Removed vanilla sprite stays absent from gui_lookup and maps to missing inline.
        assert!(atlas.gui_lookup("container/removed").is_none());
        assert!(atlas.gui_lookup("minecraft:container/removed").is_none());
        assert_eq!(
            atlas
                .inline_sprite("minecraft:gui", "container/removed")
                .map(key),
            atlas.sprites.get(MISSING_SPRITE).copied().map(key)
        );
        assert_eq!(
            atlas
                .inline_sprite("minecraft:gui", "guisrc:generated")
                .map(key),
            Some(key(generated))
        );
        assert!(atlas.gui_lookup("guisrc:unknown").is_none());
    }
}
