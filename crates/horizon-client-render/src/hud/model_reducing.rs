//! Resolution fallback for model textures that exceed the shared HUD atlas.
use super::{
    HashMap, HashSet, HudAtlas, PackedImage, ResourceSource, Result, bitmap_font_textures,
    wrap_border,
};

/// The asset namespaces the mods that are on own: only their HUD textures may
/// lose resolution, so a game without mods draws its resource packs as before.
static MOD_NAMESPACES: std::sync::RwLock<Vec<String>> = std::sync::RwLock::new(Vec::new());

/// Sets the namespaces the mods that are on own (the content root does, as it
/// loads them); returns the list it replaced, for a test to put back.
pub fn set_mod_namespaces(namespaces: Vec<String>) -> Vec<String> {
    std::mem::replace(
        &mut *MOD_NAMESPACES.write().unwrap_or_else(|e| e.into_inner()),
        namespaces,
    )
}

/// The namespaces `set_mod_namespaces` gave; none before it.
pub(super) fn mod_namespaces() -> HashSet<String> {
    let names = MOD_NAMESPACES.read().unwrap_or_else(|e| e.into_inner());
    names.iter().cloned().collect()
}

/// Only model atlas sprites may lose resolution. Font sheets can also be
/// model textures, so protect both their file names and renamed sources.
pub(super) fn reducible_model_sprites(
    root: &ResourceSource,
    images: &[PackedImage],
    bordered: &HashSet<String>,
) -> HashSet<String> {
    use crate::atlas_sources::{self, SpriteOrigin, unasked};
    let fonts: HashSet<_> = bitmap_font_textures(root).into_iter().collect();
    let protected = |name: &str| {
        let path = name.split_once(':').map_or(name, |(_, path)| path);
        path.starts_with("gui/")
            || path.starts_with("font/")
            || fonts.contains(&atlas_sources::texture_resource(name, "textures"))
    };
    let mut models: HashSet<String> = images
        .iter()
        .filter(|(name, ..)| name.starts_with("item/") || name.starts_with("block/"))
        .map(|(name, ..)| name.clone())
        .collect();
    let textures = atlas_sources::list_textures(root);
    let mut protected_aliases = HashSet::new();
    for (atlas, sources) in atlas_sources::atlases(root) {
        if atlas != "minecraft:blocks" && atlas != "minecraft:items" {
            continue;
        }
        for (id, origin) in atlas_sources::list(&sources, &textures, &mut unasked) {
            let name = id.strip_prefix("minecraft:").unwrap_or(&id).to_owned();
            if let SpriteOrigin::File(texture) = origin {
                if protected(&texture) {
                    protected_aliases.insert(name);
                } else {
                    models.insert(name);
                }
            }
        }
    }
    models.retain(|name| {
        !bordered.contains(name) && !protected(name) && !protected_aliases.contains(name)
    });
    models
}

/// The images [`HudAtlas::layout_capping_mod_textures`] leaves at full size
/// besides vanilla's: font sheets, which glyph widths are measured on, and
/// blurred sprites with their wrapped border; and, separately, the bitmap
/// font sheets among them, so [`HudAtlas::layout_halving`] can keep those
/// at full size even when one is also blurred (bordered).
pub(super) fn full_size_sprites(
    root: &ResourceSource,
    images: &[PackedImage],
    bordered: &HashSet<String>,
) -> (HashSet<String>, HashSet<String>) {
    let fonts: HashSet<_> = bitmap_font_textures(root).into_iter().collect();
    let mut keep = HashSet::new();
    let mut bitmap_fonts = HashSet::new();
    for (name, ..) in images {
        let is_font = fonts.contains(&crate::atlas_sources::texture_resource(name, "textures"));
        if is_font {
            bitmap_fonts.insert(name.clone());
        }
        if is_font || bordered.contains(name) {
            keep.insert(name.clone());
        }
    }
    (keep, bitmap_fonts)
}

impl HudAtlas {
    /// `layout`, but when `extras` (Custom Item Textures) make the images more than `max`
    /// holds, without them: they are left out, not the packs.
    pub(super) fn layout_leaving_out(
        images: &mut Vec<PackedImage>,
        animated: &mut Vec<String>,
        extras: &HashSet<String>,
        max: u32,
    ) -> Result<(u32, Vec<(u32, u32)>, u32)> {
        match Self::layout(images, max) {
            Err(e) if !extras.is_empty() => {
                images.retain(|i| !extras.contains(&i.0));
                animated.retain(|n| !extras.contains(n));
                let layout = Self::layout(images, max)?;
                log::warn!("left out the custom item textures: {e}");
                Ok(layout)
            }
            layout => layout,
        }
    }
    /// Last resort for a pack that exceeds the shared atlas: halve model
    /// textures until they fit, retaining their logical GUI sizes. Never
    /// shrink run-time slots (empty pixels), or below the vanilla 16 texels.
    pub(super) fn layout_reducing_models(
        images: &mut [PackedImage],
        gui_sizes: &mut HashMap<String, (u32, u32)>,
        models: &HashSet<String>,
        max: u32,
    ) -> Result<(u32, Vec<(u32, u32)>, u32)> {
        loop {
            let error = match Self::layout(images, max) {
                Ok(layout) => return Ok(layout),
                Err(error) => error,
            };
            let mut changed = false;
            for (name, w, h, pixels) in images.iter_mut() {
                if !models.contains(name) || pixels.is_empty() || (*w <= 16 && *h <= 16) {
                    continue;
                }
                let (nw, nh) = ((*w / 2).max((*w).min(16)), (*h / 2).max((*h).min(16)));
                gui_sizes.entry(name.clone()).or_insert((*w, *h));
                *pixels = scaled(pixels, (*w, *h), (nw, nh));
                (*w, *h) = (nw, nh);
                changed = true;
            }
            if !changed {
                return Err(error);
            }
            images.sort_by(|a, b| b.2.cmp(&a.2).then(b.1.cmp(&a.1)));
        }
    }
    /// When the model textures at their smallest still don't fit (a modpack's
    /// GUI and entity textures: All the Mods 10 brings over 200 million texels
    /// of GUI alone), cap the longer side of every other texture of a mod's
    /// namespace (`mods`), halving the cap until the atlas holds them: the
    /// largest lose resolution first and keep their logical GUI size, as the
    /// models do. Vanilla's textures, Horizon's, a resource pack's own
    /// namespaces, `keep` (font sheets, blurred sprites) and run-time slots stay
    /// as they are, and below 16 texels nothing shrinks.
    pub(super) fn layout_capping_mod_textures(
        images: &mut [PackedImage],
        gui_sizes: &mut HashMap<String, (u32, u32)>,
        keep: &HashSet<String>,
        mods: &HashSet<String>,
        max: u32,
    ) -> Result<(u32, Vec<(u32, u32)>, u32)> {
        let capped = |name: &str, pixels: &[u8]| {
            !pixels.is_empty()
                && !keep.contains(name)
                && name.split_once(':').is_some_and(|(ns, _)| {
                    ns != "minecraft" && ns != "horizon" && mods.contains(ns)
                })
        };
        let mut cap = images
            .iter()
            .filter(|(name, _, _, pixels)| capped(name, pixels))
            .map(|(_, w, h, _)| (*w).max(*h))
            .max()
            .unwrap_or(0);
        loop {
            let error = match Self::layout(images, max) {
                Ok(layout) => return Ok(layout),
                Err(error) => error,
            };
            // Halve the cap down to 16 texels, which is tried too, and no further.
            if cap <= 16 {
                return Err(error);
            }
            cap = (cap / 2).max(16);
            let mut changed = false;
            for (name, w, h, pixels) in images.iter_mut() {
                let side = (*w).max(*h);
                if side <= cap || !capped(name, pixels) {
                    continue;
                }
                // In 64 bits: a side times the cap passes `u32` for a very long particle strip.
                let fit = |v: u32| (u64::from(v) * u64::from(cap) / u64::from(side)).max(1) as u32;
                let (nw, nh) = (fit(*w), fit(*h));
                gui_sizes.entry(name.clone()).or_insert((*w, *h));
                *pixels = scaled(pixels, (*w, *h), (nw, nh));
                (*w, *h) = (nw, nh);
                changed = true;
            }
            if changed {
                images.sort_by(|a, b| b.2.cmp(&a.2).then(b.1.cmp(&a.1)));
            }
        }
    }

    /// A pack's high-resolution sprites — the ones the default resources name
    /// at a smaller logical size — halve until the atlas holds them, down to
    /// that logical size: below it, a sprite draws under one texel per GUI
    /// pixel. Sprites the default resources do not name (their logical size
    /// is their own), particles, and the run-time slots (empty pixels) keep
    /// their pixels.
    pub(super) fn layout_reducing_hires(
        images: &mut [PackedImage],
        gui_sizes: &HashMap<String, (u32, u32)>,
        max: u32,
    ) -> Result<(u32, Vec<(u32, u32)>, u32)> {
        loop {
            let error = match Self::layout(images, max) {
                Ok(layout) => return Ok(layout),
                Err(error) => error,
            };
            let mut changed = false;
            for (name, w, h, pixels) in images.iter_mut() {
                let Some((gw, gh)) = gui_sizes
                    .get(name)
                    .copied()
                    .filter(|&(gw, gh)| gw > 0 && gh > 0)
                else {
                    continue;
                };
                if pixels.is_empty() || (*w <= gw && *h <= gh) {
                    continue;
                }
                // One halving step, never past the logical size or the size
                // the sprite already has.
                let step = |v: u32, logical: u32| ((v / 2).max(logical)).min(v).max(1);
                let (nw, nh) = (step(*w, gw), step(*h, gh));
                *pixels = scaled(pixels, (*w, *h), (nw, nh));
                (*w, *h) = (nw, nh);
                changed = true;
            }
            if !changed {
                return Err(error);
            }
            images.sort_by(|a, b| b.2.cmp(&a.2).then(b.1.cmp(&a.1)));
        }
    }

    /// Last resort for a pack that exceeds the atlas the GPU takes: halve the
    /// larger sprites until it fits, retaining their sizes before halving as
    /// their logical GUI sizes, so they draw at the same size from fewer
    /// texels. Bitmap font sheets (`bitmap_fonts`, from
    /// [`full_size_sprites`]) keep every texel whatever their border, as do
    /// GUI and Horizon's own sprites, run-time slots (empty pixels) and
    /// sprites of 32x32 or less; the other sprites in `keep` (the blurred
    /// ones) keep theirs only unbordered, and a blurred sprite wraps its
    /// border again from its halved edges. Every round shrinks the larger
    /// side of each halved sprite towards that floor, so the loop ends:
    /// when nothing is left to halve, the layout's error stands.
    pub(super) fn layout_halving(
        images: &mut [PackedImage],
        gui_sizes: &mut HashMap<String, (u32, u32)>,
        bordered: &HashSet<String>,
        keep: &HashSet<String>,
        bitmap_fonts: &HashSet<String>,
        max: u32,
    ) -> Result<(u32, Vec<(u32, u32)>, u32)> {
        loop {
            let error = match Self::layout(images, max) {
                Ok(layout) => return Ok(layout),
                Err(error) => error,
            };
            let mut halved = false;
            for image in images.iter_mut() {
                let (name, w, h, pixels) = image;
                let border = u32::from(bordered.contains(name));
                let (iw, ih) = (w.saturating_sub(2 * border), h.saturating_sub(2 * border));
                let path = name.split_once(':').map_or(name.as_str(), |(_, p)| p);
                let preserved = pixels.is_empty()
                    || iw == 0
                    || ih == 0
                    || (iw <= 32 && ih <= 32)
                    || bitmap_fonts.contains(name)
                    || (border == 0 && keep.contains(name))
                    || ["font/", "gui/", "ui/", "horizon/"]
                        .iter()
                        .any(|prefix| path.starts_with(prefix));
                if preserved {
                    continue;
                }
                let (nw, nh) = ((iw / 2).max(1), (ih / 2).max(1));
                if (nw, nh) == (iw, ih) {
                    continue;
                }
                gui_sizes.entry(name.clone()).or_insert((iw, ih));
                // Nearest texel of the inside of the border, as `scaled` samples.
                let stride = u64::from(*w);
                let mut smaller = Vec::with_capacity((nw * nh * 4) as usize);
                for y in 0..nh {
                    let by = u64::from(border) + u64::from(y) * u64::from(ih) / u64::from(nh);
                    for x in 0..nw {
                        let bx = u64::from(border) + u64::from(x) * u64::from(iw) / u64::from(nw);
                        let at = ((by * stride + bx) * 4) as usize;
                        smaller.extend_from_slice(&pixels[at..at + 4]);
                    }
                }
                let smaller = (name.clone(), nw, nh, smaller);
                *image = if border == 1 {
                    wrap_border(&smaller)
                } else {
                    smaller
                };
                halved = true;
            }
            if !halved {
                return Err(error);
            }
            images.sort_by(|a, b| b.2.cmp(&a.2).then(b.1.cmp(&a.1)));
        }
    }
}

/// `pixels` (`from`, RGBA) at `to`, nearest texel.
fn scaled(pixels: &[u8], from: (u32, u32), to: (u32, u32)) -> Vec<u8> {
    let ((w, h), (nw, nh)) = (from, to);
    let mut out = Vec::with_capacity((nw * nh * 4) as usize);
    for y in 0..nh {
        for x in 0..nw {
            let (y, x) = (u64::from(y), u64::from(x));
            let row = y * u64::from(h) / u64::from(nh);
            let at = ((row * u64::from(w) + x * u64::from(w) / u64::from(nw)) * 4) as usize;
            out.extend_from_slice(&pixels[at..at + 4]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{HashMap, HashSet, HudAtlas, PackedImage};
    use crate::hud::{GLYPH_ROWS, MAX_ATLAS_SIZE, clamp_atlas_limit, wrap_border};

    fn solid(name: &str, side: u32, value: u8) -> PackedImage {
        (
            name.into(),
            side,
            side,
            vec![value; (side * side * 4) as usize],
        )
    }

    fn sorted(mut images: Vec<PackedImage>) -> Vec<PackedImage> {
        images.sort_by(|a, b| b.2.cmp(&a.2).then(b.1.cmp(&a.1)));
        images
    }

    fn find<'a>(images: &'a [PackedImage], name: &str) -> &'a PackedImage {
        images.iter().find(|i| i.0 == name).unwrap()
    }

    /// A 256x256 blurred particle whose texels hold their column, with its border.
    fn bordered_particle() -> PackedImage {
        let rgba = (0..256 * 256).flat_map(|i| [(i % 256) as u8; 4]).collect();
        wrap_border(&("particle/big".into(), 256, 256, rgba))
    }

    /// A pack that fits the largest atlas but not a 4096 GPU: its large sprites
    /// are halved until it fits, while fonts, GUI and Horizon's own sprites,
    /// run-time slots and tiny sprites keep every texel.
    #[test]
    fn sprites_too_large_for_the_limit_are_halved_and_the_rest_kept() {
        let mut images: Vec<PackedImage> = (0..12)
            .map(|i| solid(&format!("entity/mob{i}"), 1024, 9))
            .collect();
        images.push(solid("font/ascii", 128, 1));
        // A font sheet under another name: kept by the keep set, as the pack
        // builds it from the font sheets and blurred sprites.
        images.push(solid("entity/fontsheet", 128, 4));
        images.push(solid("gui/container/generic_54", 256, 2));
        images.push(solid("somemod:gui/icon", 128, 5));
        images.push(solid("horizon/map0", 128, 3));
        images.push(("horizon/slot".into(), 256, 256, Vec::new()));
        images.push(solid("entity/small", 32, 6));
        images.push(bordered_particle());
        let mut images = sorted(images);
        assert!(HudAtlas::layout(&images, MAX_ATLAS_SIZE).is_ok());
        assert!(HudAtlas::layout(&images, 4096).is_err());
        let bordered = HashSet::from(["particle/big".to_owned()]);
        let keep = HashSet::from(["particle/big".to_owned(), "entity/fontsheet".to_owned()]);
        let bitmap_fonts = HashSet::from(["entity/fontsheet".to_owned()]);
        let mut sizes = HashMap::new();
        let (width, _, glyph_region) = HudAtlas::layout_halving(
            &mut images,
            &mut sizes,
            &bordered,
            &keep,
            &bitmap_fonts,
            4096,
        )
        .unwrap();
        assert!(width <= 4096 && glyph_region + GLYPH_ROWS <= 4096);
        // Halved once (1024 -> 512), drawn at their original size.
        let mob = find(&images, "entity/mob0");
        assert_eq!((mob.1, mob.2, mob.3.len()), (512, 512, 512 * 512 * 4));
        assert!(mob.3.iter().all(|&v| v == 9));
        assert_eq!(sizes["entity/mob0"], (1024, 1024));
        // The blurred particle: its inside halved once (256 -> 128), the border
        // wrapped again from the halved edges, at its original size.
        let inner: Vec<u8> = (0..128 * 128)
            .flat_map(|i| [((i % 128) * 2) as u8; 4])
            .collect();
        assert_eq!(
            find(&images, "particle/big"),
            &wrap_border(&("particle/big".into(), 128, 128, inner))
        );
        assert_eq!(sizes["particle/big"], (256, 256));
        // The font, GUI sprite, namespaced GUI sprite, Horizon's own sprite,
        // run-time slot, kept font sheet and tiny sprite keep every texel.
        for (name, side) in [
            ("font/ascii", 128),
            ("entity/fontsheet", 128),
            ("gui/container/generic_54", 256),
            ("somemod:gui/icon", 128),
            ("horizon/map0", 128),
            ("horizon/slot", 256),
            ("entity/small", 32),
        ] {
            let image = find(&images, name);
            assert_eq!((image.1, image.2), (side, side), "{name}");
            assert!(!sizes.contains_key(name), "{name}");
        }
    }

    /// A bitmap font sheet outside `font/` with a blur border: it is in
    /// both `keep` and `bordered`, but as a font sheet it stays at full
    /// size (border included) while the sprites that overflow halve.
    #[test]
    fn a_blurred_bitmap_font_sheet_outside_font_is_not_halved() {
        let mut images: Vec<PackedImage> = (0..12)
            .map(|i| solid(&format!("entity/mob{i}"), 1024, 9))
            .collect();
        let font_sheet = wrap_border(&(
            "entity/blurredfontsheet".into(),
            128,
            128,
            vec![7; 128 * 128 * 4],
        ));
        let expected = font_sheet.clone();
        images.push(font_sheet);
        let mut images = sorted(images);
        assert!(HudAtlas::layout(&images, 4096).is_err());
        let bordered = HashSet::from(["entity/blurredfontsheet".to_owned()]);
        let keep = HashSet::from(["entity/blurredfontsheet".to_owned()]);
        let bitmap_fonts = HashSet::from(["entity/blurredfontsheet".to_owned()]);
        let mut sizes = HashMap::new();
        HudAtlas::layout_halving(
            &mut images,
            &mut sizes,
            &bordered,
            &keep,
            &bitmap_fonts,
            4096,
        )
        .unwrap();
        assert_eq!(find(&images, "entity/blurredfontsheet"), &expected);
        assert!(!sizes.contains_key("entity/blurredfontsheet"));
        // The overflow really was relieved by halving the other sprites.
        let mob = find(&images, "entity/mob0");
        assert_eq!((mob.1, mob.2), (512, 512));
    }

    /// The same halving against a 1024 limit, two rounds deep.
    #[test]
    fn sprites_too_large_for_a_small_limit_are_halved_until_they_fit() {
        let mut images = sorted(
            (0..40)
                .map(|i| solid(&format!("entity/mob{i}"), 256, 3))
                .collect(),
        );
        let mut sizes = HashMap::new();
        let (width, _, glyph_region) = HudAtlas::layout_halving(
            &mut images,
            &mut sizes,
            &HashSet::new(),
            &HashSet::new(),
            &HashSet::new(),
            1024,
        )
        .unwrap();
        assert!(width <= 1024 && glyph_region + GLYPH_ROWS <= 1024);
        let mob = find(&images, "entity/mob0");
        assert_eq!((mob.1, mob.2), (64, 64));
        assert_eq!(sizes["entity/mob0"], (256, 256));
    }

    /// A pack that already fits the limit is packed exactly as before: no
    /// sprite changes, no logical sizes recorded.
    #[test]
    fn a_pack_that_fits_the_limit_is_untouched() {
        let expected = sorted((0..400).map(|i| solid(&format!("i{i}"), 64, 0)).collect());
        let mut images = expected.clone();
        let mut sizes = HashMap::new();
        HudAtlas::layout_halving(
            &mut images,
            &mut sizes,
            &HashSet::new(),
            &HashSet::new(),
            &HashSet::new(),
            8192,
        )
        .unwrap();
        assert_eq!(images, expected);
        assert!(sizes.is_empty());
    }

    /// When only preserved sprites are left, halving stops at the floor and
    /// the layout's error stands, instead of looping.
    #[test]
    fn a_pack_of_only_preserved_sprites_still_fails() {
        let mut images = sorted(
            (0..40)
                .map(|i| solid(&format!("gui/big{i}"), 256, 0))
                .collect(),
        );
        let error = HudAtlas::layout_halving(
            &mut images,
            &mut HashMap::new(),
            &HashSet::new(),
            &HashSet::new(),
            &HashSet::new(),
            1024,
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("do not fit a 1024x1024 atlas"),
            "{error}"
        );
    }

    #[test]
    fn the_atlas_limit_is_the_gpus_up_to_the_largest_atlas_side() {
        assert_eq!(clamp_atlas_limit(32768), MAX_ATLAS_SIZE);
        assert_eq!(clamp_atlas_limit(8192), 8192);
        assert_eq!(clamp_atlas_limit(4096), 4096);
        assert_eq!(clamp_atlas_limit(1), 1);
        assert_eq!(clamp_atlas_limit(0), 1);
    }
}
