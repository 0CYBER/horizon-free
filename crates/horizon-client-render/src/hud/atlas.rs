use super::*;

/// The most texels of OptiFine random entity variants and custom entity models' textures the
/// entity atlas packs: 2048 rows of its 4096, which keeps the default atlas (4096x5120) under
/// the 8192 rows many GPUs take.
pub(super) const RANDOM_TEXELS: u64 = 4096 * 2048;
/// The images beside the textures the atlas walks (random variants, custom entity models'
/// textures) and their `overlays` the atlas packs: random variants first, then the custom
/// entity models' textures (`cem`), then every overlay, by name within each, while their sizes
/// add up to at most `budget` texels. A full budget drops glows before looks, and a model's
/// texture before a variant that already drew.
pub(super) fn budgeted<'a>(
    source: &ResourceSource,
    shadow: Option<&ResourceSource>,
    named: &HashMap<String, String>,
    files: impl Iterator<Item = &'a String>,
    overlays: &HashSet<String>,
    cem: &HashSet<String>,
    budget: u64,
) -> HashSet<String> {
    let mut files: Vec<&String> = files.collect();
    files.sort_by_key(|p| (overlays.contains(*p), cem.contains(*p), *p));
    within_budget(source, shadow, named, &files, budget)
}
/// The CEM folder textures that budget as model textures: every one of `cem` except the
/// companions paired beside them (`companions`, the blink frames and emissive overlays the
/// scans found), which budget with the overlays instead and so never push a model's own
/// texture out. A texture whose name ends in the emissive suffix with no base beside it is
/// no companion anyone paired, so it stays a model texture.
pub(super) fn cem_base_textures(
    cem: &[(String, String)],
    companions: &HashSet<String>,
) -> HashSet<String> {
    cem.iter()
        .map(|(path, _)| path.clone())
        .filter(|path| !companions.contains(path))
        .collect()
}
/// The companion files of the `named` textures `kept` dropped, walked and named alike: each
/// dropped texture's own file, its blink frames and the emissive overlay of each. A companion
/// in `kept` leaves with its base, and its own companions leave with it. A named file is an
/// orphan only when the scans paired it (`companions`): a model texture or variant whose name
/// merely looks like a companion's stays with the budget's verdict.
pub(super) fn orphaned_companions(
    named: &HashMap<String, String>,
    companions: &HashSet<String>,
    kept: &HashSet<String>,
    suffix: &str,
) -> HashSet<String> {
    let png = format!("{suffix}.png");
    let mut dropped: Vec<_> = named.keys().filter(|p| !kept.contains(*p)).collect();
    let mut orphans = HashSet::new();
    while let Some(path) = dropped.pop() {
        let Some(stem) = path.strip_suffix(".png") else {
            continue;
        };
        for frame in ["", "_blink", "_blink2"] {
            for child in [format!("{stem}{frame}.png"), format!("{stem}{frame}{png}")] {
                if named.contains_key(&child) && !companions.contains(&child) {
                    continue;
                }
                // Visit each kept companion once to find its own companions.
                let next = kept.get(&child);
                if orphans.insert(child)
                    && let Some(next) = next
                {
                    dropped.push(next);
                }
            }
        }
    }
    orphans
}
/// The widest image `pack` puts in the atlas, but GUI sprites (and fonts, which may be taller).
pub(super) const MAX_PACKED_WIDTH: u32 = 1024;
/// The tallest image `pack` puts in the atlas, but GUI sprites and fonts.
pub(super) const MAX_PACKED_HEIGHT: u32 = 512;
/// Whether `pack` takes an image of this size (but GUI sprites and fonts).
pub(super) fn fits_packed(w: u32, h: u32) -> bool {
    w <= MAX_PACKED_WIDTH && h <= MAX_PACKED_HEIGHT
}
/// Whether a block or item model can draw the sprite `name`: vanilla's blocks and items atlases
/// stitch such a texture at any size, and world item models draw from this atlas.
pub(super) fn model_texture(name: &str) -> bool {
    let path = name.split_once(':').map_or(name, |(_, path)| path);
    path.starts_with("item/") || path.starts_with("block/")
}
/// The size `pack` gives a texture, from its header and `.mcmeta` alone: an animated strip's
/// first frame (as `first_frame` cuts it), a still image whole; and whether it is animated.
/// `None` when it can't be read.
pub(super) fn packed_size(source: &ResourceSource, path: &str) -> Option<((u32, u32), bool)> {
    let (w, h) = png_size(source, path)?;
    let mcmeta = source.read_to_string(&format!("{path}.mcmeta")).ok();
    let Some(animation) = animation_of(mcmeta.as_deref()) else {
        return Some(((w, h), false));
    };
    Some((
        strip_frame_size(w, h, Some(&animation)).map_or((w, h), |(fw, fh)| {
            let side = fw.max(fh);
            (side, side)
        }),
        true,
    ))
}
/// The `files` (in order) whose packed sizes add up to at most `budget` texels. One `pack`
/// refuses for its size costs nothing, and one that would pass the budget is left out
/// without charging it, so smaller ones after it still fit. The size gate is `decode_one`'s:
/// a shadowed default's size (`gui_size`, read from `shadow`, as `decode_one` reads it) when
/// the file at `named[file]` has one, the packed size otherwise; the charge is the packed size.
pub(super) fn within_budget(
    source: &ResourceSource,
    shadow: Option<&ResourceSource>,
    named: &HashMap<String, String>,
    files: &[&String],
    budget: u64,
) -> HashSet<String> {
    let mut texels = 0u64;
    files
        .iter()
        .filter(|p| {
            let ((w, h), animated) = packed_size(source, p).unwrap_or(((0, 0), false));
            let name = named.get(p.as_str());
            let particle =
                name.is_some_and(|n| n.starts_with("particle/") || n.contains(":particle/"));
            let (gw, gh) = if particle {
                (0, 0)
            } else {
                shadow
                    .and_then(|s| {
                        png_size(
                            s,
                            &crate::atlas_sources::texture_resource(name?, "textures"),
                        )
                    })
                    .map(|(dw, dh)| {
                        if animated {
                            let side = dw.min(dh);
                            (side, side)
                        } else {
                            (dw, dh)
                        }
                    })
                    .filter(|&size| size != (w, h))
                    .unwrap_or((w, h))
            };
            let gui = name.is_some_and(|n| is_gui_sprite(n));
            let font = name.is_some_and(|n| n.starts_with("font/")) && gw <= MAX_PACKED_WIDTH;
            if !(gui || font || fits_packed(gw, gh)) {
                return false;
            }
            match texels
                .checked_add(u64::from(w) * u64::from(h))
                .filter(|&total| total <= budget)
            {
                Some(total) => {
                    texels = total;
                    true
                }
                None => false,
            }
        })
        .map(|p| (*p).clone())
        .collect()
}

pub(super) fn walk(source: &ResourceSource, directory: &str, out: &mut Vec<String>) {
    out.extend(
        source
            .list(&format!("{directory}/"))
            .into_iter()
            .filter(|name| name.ends_with(".png")),
    );
}

pub(super) fn is_gui_sprite(name: &str) -> bool {
    name.split_once(':')
        .map_or(name, |(_, path)| path)
        .starts_with("gui/")
}

/// A shelf needs a trailing column and row. Blurred sprites also have a
/// wrapped texel on each edge, and glyphs occupy the rows after the shelves.
pub(super) fn gui_sprite_fits_atlas(w: u32, h: u32, blur: bool) -> bool {
    let border = if blur { 2 } else { 0 };
    u64::from(w) + border < u64::from(MAX_ATLAS_SIZE)
        && u64::from(h) + border + u64::from(GLYPH_ROWS) < u64::from(MAX_ATLAS_SIZE)
}

/// A packed atlas image: sprite name, size and RGBA pixels.
pub(super) type PackedImage = (String, u32, u32, Vec<u8>);

/// A frame of an animated strip at `x, y`, nearest-resampled to the longer
/// side of the frame: array layers are square, as `Sprites::load` keeps them
/// for the world's sprite arrays.
pub(super) fn strip_frame(pixels: &[u8], stride: u32, x: u32, y: u32, w: u32, h: u32) -> Vec<u8> {
    let side = w.max(h);
    let mut out = Vec::with_capacity(side as usize * side as usize * 4);
    for row in 0..side {
        let source_row = y + row * h / side;
        for column in 0..side {
            let at = ((source_row * stride + x + column * w / side) * 4) as usize;
            out.extend_from_slice(&pixels[at..at + 4]);
        }
    }
    out
}
/// The `animation` section of a texture's `.mcmeta`.
pub(super) fn animation_of(mcmeta: Option<&str>) -> Option<AnimationMetadata> {
    let meta: serde_json::Value = crate::packs::first_json(mcmeta?.as_bytes()).ok()?;
    AnimationMetadata::from_json(&meta.get("animation")?.to_string()).ok()
}
/// An animated strip's first frame: the region the mcmeta's frame size picks
/// (`AnimationMetadataSection.frameSize`), which is the top-left square unless
/// it names other dimensions or the frames run along a row.
pub(super) fn first_frame(
    (w, h, pixels): (u32, u32, Vec<u8>),
    animation: Option<&AnimationMetadata>,
) -> (u32, u32, Vec<u8>) {
    match strip_frame_size(w, h, animation) {
        Some((fw, fh)) => {
            let side = fw.max(fh);
            (side, side, strip_frame(&pixels, w, 0, 0, fw, fh))
        }
        None => (w, h, pixels),
    }
}
/// The frame `first_frame` cuts from a `w`x`h` strip, or `None` when it keeps the whole image.
pub(super) fn strip_frame_size(
    w: u32,
    h: u32,
    animation: Option<&AnimationMetadata>,
) -> Option<(u32, u32)> {
    let [fw, fh] = animation.map_or([w.min(h) as i32; 2], |meta| {
        meta.frame_size(w as i32, h as i32)
    });
    match (u32::try_from(fw), u32::try_from(fh)) {
        // A frame whose square no atlas holds keeps the whole image, as frame metadata that
        // doesn't fit does, rather than ask for gigabytes.
        (Ok(fw), Ok(fh))
            if fw > 0
                && fh > 0
                && w.is_multiple_of(fw)
                && h.is_multiple_of(fh)
                && (fw, fh) != (w, h)
                && crate::sprites::check_frames(fw.max(fh), 1).is_ok() =>
        {
            Some((fw, fh))
        }
        _ => None,
    }
}
/// `image` inside a one-texel border copied from its opposite edges, the
/// texels repeat addressing reads past each edge.
pub(super) fn wrap_border((name, w, h, data): &PackedImage) -> PackedImage {
    let (bw, bh) = (w + 2, h + 2);
    let mut out = Vec::with_capacity((bw * bh * 4) as usize);
    for y in 0..bh {
        let row = (y + h - 1) % h;
        for x in 0..bw {
            let at = ((row * w + (x + w - 1) % w) * 4) as usize;
            out.extend_from_slice(&data[at..at + 4]);
        }
    }
    (name.clone(), bw, bh, out)
}
/// The textures the enabled packs' Custom Item Textures rules draw, beyond those already packed:
/// item rules' textures and their JSON models', armour and elytra rules' textures, under their
/// `cit_assets` ids, with their flags and whether they animate. An animated strip keeps its
/// first frame; a still texture is packed whole. None without `optifine/cit` rules.
pub(super) fn cit_sprites(
    root: &ResourceSource,
    packed: &[PackedImage],
) -> Vec<(PackedImage, Option<TextureFlags>, bool)> {
    let have: HashSet<&str> = packed.iter().map(|i| i.0.as_str()).collect();
    let rules = crate::cit::load_rules(root);
    let mut ids = crate::cit_assets::item_sprites(&rules);
    if !rules.is_empty() {
        let models = crate::cit_assets::load_models(root, &rules);
        ids.extend(crate::cit_assets::model_sprites(&models));
        ids.extend(crate::cit_armor::armor_sprites(&rules));
    }
    let ids: Vec<String> = ids
        .into_iter()
        // Vanilla's sprites are packed without their namespace, as `sprite_name` looks them up;
        // Horizon's own (`horizon/white`, the run-time slots) are added after, and stay its own.
        .filter(|id| {
            let name = id.strip_prefix("minecraft:").unwrap_or(id);
            !have.contains(name) && !name.starts_with("horizon/")
        })
        .collect();
    // No more than the atlas could ever hold, by their headers, so a pack naming thousands of
    // big textures is cut short before they are decoded, not after. Each is charged what it
    // can be packed as (a strip's frame, or a still image whole), 1024x512 at most since
    // `cit_sprite` refuses more, with a gutter;
    // the glyph rows and the shelves' waste (a tenth) are kept aside.
    let side = u64::from(MAX_ATLAS_SIZE);
    let used: u64 = packed
        .iter()
        .map(|i| u64::from(i.1 + 1) * u64::from(i.2 + 1))
        .sum();
    let mut left = (side * side * 9 / 10).saturating_sub(side * u64::from(GLYPH_ROWS) + used);
    let before = ids.len();
    let ids: Vec<String> = ids
        .into_iter()
        .filter(|id| {
            let path = crate::atlas_sources::texture_resource(id, "textures");
            let Some((w, h)) = png_size(root, &path) else {
                return true;
            };
            let (w, h) = (u64::from(w), u64::from(h));
            if w * h > 1024 * 512 * 64 {
                // Refused by `cit_sprite` without decoding: costs nothing.
                return true;
            }
            // A strip's frame is at most its width squared; a still image is all of it.
            let frame = (w * h).min(w * w).min(1024 * 512) + w + h + 1;
            match left.checked_sub(frame) {
                Some(rest) => {
                    left = rest;
                    true
                }
                None => false,
            }
        })
        .collect();
    if ids.len() < before {
        log::warn!(
            "left out {} custom item textures: more than the atlas holds",
            before - ids.len()
        );
    }
    // Decoded on the threads `pack` decodes the rest on: a big pack names thousands.
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let chunk = ids.len().div_ceil(threads).max(1);
    std::thread::scope(|scope| {
        let workers: Vec<_> = ids
            .chunks(chunk)
            .map(|ids| scope.spawn(|| ids.iter().filter_map(|id| cit_sprite(root, id)).collect()))
            .collect();
        workers
            .into_iter()
            .flat_map(|w| {
                w.join().unwrap_or_else(|_| {
                    log::warn!("a custom item texture decoder panicked; its textures are left out");
                    Vec::new()
                })
            })
            .collect()
    })
}
/// One of `cit_sprites`, or `None` (with a warning) when it does not load or is too big.
pub(super) fn cit_sprite(
    root: &ResourceSource,
    id: &str,
) -> Option<(PackedImage, Option<TextureFlags>, bool)> {
    let name = id.strip_prefix("minecraft:").unwrap_or(id);
    let path = crate::atlas_sources::texture_resource(id, "textures");
    // The limit `pack` keeps every other texture to, for a frame; and from the header first,
    // so an image bigger than 64 such frames is never decoded.
    let fits = |w: u32, h: u32| w <= 1024 && h <= 512;
    if let Some((w, h)) = png_size(root, &path)
        && u64::from(w) * u64::from(h) > 1024 * 512 * 64
    {
        log::warn!("skipped custom item texture {}: {w}x{h}", path);
        return None;
    }
    let image = match decode_resource(root, &path) {
        Ok(image) => image,
        Err(e) => {
            log::warn!("skipped custom item texture {}: {e}", path);
            return None;
        }
    };
    let mcmeta = root.read_to_string(&format!("{path}.mcmeta")).ok();
    let animation = animation_of(mcmeta.as_deref());
    // Only an animation is cut to its first frame: a still CIT texture is drawn whole, and
    // armour layers are twice as wide as they are tall.
    let (w, h, pixels) = match &animation {
        Some(animation) => first_frame(image, Some(animation)),
        None => image,
    };
    if !fits(w, h) {
        log::warn!("skipped custom item texture {}: {w}x{h}", path);
        return None;
    }
    let flags = mcmeta.as_deref().and_then(TextureFlags::from_mcmeta);
    Some(((name.to_owned(), w, h, pixels), flags, animation.is_some()))
}
/// The texture of every `bitmap` font provider. A provider's `file` may name
/// any texture, so a pack's glyph sheet need not live under `textures/font`.
pub(super) fn bitmap_font_textures(root: &ResourceSource) -> Vec<String> {
    let defs = root
        .namespaces("assets")
        .into_iter()
        .flat_map(|ns| root.list(&format!("assets/{ns}/font/")))
        .filter(|path| path.ends_with(".json"));
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for def in defs {
        let Ok(bytes) = root.read(&def) else { continue };
        let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
        let Ok(json) = serde_json::from_slice::<serde_json::Value>(bytes) else {
            continue;
        };
        for p in json["providers"].as_array().into_iter().flatten() {
            if p["type"] != "bitmap" {
                continue;
            }
            let Some(file) = p["file"].as_str() else {
                continue;
            };
            let (ns, path) = file.split_once(':').unwrap_or(("minecraft", file));
            let path = format!("assets/{ns}/textures/{path}");
            if root.contains(&path) && seen.insert(path.clone()) {
                out.push(path);
            }
        }
    }
    out
}

/// Folders of `assets/minecraft/textures/` that [`HudAtlas::pack`] walks for
/// the full atlas. A pack may add others through `atlases/blocks.json`.
pub(super) const WALKED_TEXTURE_FOLDERS: &[&str] = &[
    "gui",
    "item",
    "block",
    "font",
    "environment",
    "misc",
    "painting",
    "entity",
    "particle",
    "mob_effect",
    "map",
];

pub(super) fn walked_minecraft_texture(name: &str) -> bool {
    WALKED_TEXTURE_FOLDERS
        .iter()
        .any(|folder| name.starts_with(folder) && name.as_bytes().get(folder.len()) == Some(&b'/'))
}

/// `MissingTextureAtlasSprite`: what a sprite the atlas lacks draws as.
pub const MISSING_SPRITE: &str = "horizon/missing";

/// The used width of each Standard Galactic letter (A-Z, a-z) in the
/// `font/ascii_sga` sheet: one past its last column with a texel that isn't
/// transparent.
pub(super) fn galactic_widths(
    sprites: &HashMap<String, Rect>,
    pixels: &[u8],
    width: u32,
    height: u32,
) -> [u16; 128] {
    let mut widths = [0u16; 128];
    let Some(sheet) = sprites.get("font/ascii_sga") else {
        return widths;
    };
    let cell = sheet.texels((width, height)).0 / 16;
    let (px, py) = (
        (sheet.u0 * width as f32).round() as u32,
        (sheet.v0 * height as f32).round() as u32,
    );
    for code in (0x41..=0x5Au32).chain(0x61..=0x7A) {
        let (cx, cy) = (px + code % 16 * cell, py + code / 16 * cell);
        let alpha = |x: u32, y: u32| {
            pixels
                .get(((y * width + x) * 4 + 3) as usize)
                .copied()
                .unwrap_or(0)
        };
        widths[code as usize] = (0..cell)
            .rev()
            .find(|&dx| (0..cell).any(|dy| alpha(cx + dx, cy + dy) != 0))
            .map_or(0, |dx| (dx + 1).min(u32::from(u16::MAX)) as u16);
    }
    widths
}
/// `TextureAtlas.dumpContents` (`F3 + S`, vanilla's "dynamic textures"): the atlas
/// written as `name.png` beside `name.txt`, every sprite in name order with its
/// rect in texels (`dumpSpriteNames`). Vanilla names each file after its atlas
/// with `/` and `:` as `_` (`Identifier.toDebugFileName`); Horizon packs the GUI,
/// font, particle, map and skin sprites into one atlas, so one file stands in for
/// the atlases vanilla dumps apart.
pub fn dump_atlas(
    dir: &Path,
    name: &str,
    width: u32,
    height: u32,
    pixels: &[u8],
    sprites: &HashMap<String, Rect>,
) -> std::io::Result<PathBuf> {
    // A build whose pixels were freed (`fonts`) has the size and no texels:
    // write nothing rather than a file every reader would reject.
    if pixels.len() != (width as usize) * (height as usize) * 4 {
        return Err(std::io::Error::other(format!(
            "wrong data size, expected {} got {}",
            (width as usize) * (height as usize) * 4,
            pixels.len()
        )));
    }
    fs::create_dir_all(dir)?;
    let png_path = dir.join(format!("{name}.png"));
    let mut encoder = png::Encoder::new(fs::File::create(&png_path)?, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(std::io::Error::other)?;
    writer
        .write_image_data(pixels)
        .map_err(std::io::Error::other)?;
    drop(writer);
    let mut names = sprites.iter().collect::<Vec<_>>();
    names.sort_by(|a, b| a.0.cmp(b.0));
    let mut list = String::new();
    for (sprite, rect) in names {
        let (w, h) = rect.texels((width, height));
        let x = (rect.u0 * width as f32).round() as u32;
        let y = (rect.v0 * height as f32).round() as u32;
        list.push_str(&format!("{sprite}\tx={x}\ty={y}\tw={w}\th={h}\n"));
    }
    fs::write(dir.join(format!("{name}.txt")), list)?;
    Ok(png_path)
}

/// Whether `name` (`gui/icon_n`) is a LabPBR map of a texture beside it (`gui/icon`) that is
/// read as one (`read_maps`): the world's sprites own it, so the atlas does not draw it again.
/// With the maps not read it is an ordinary image like any other.
pub(super) fn is_companion_map(root: &ResourceSource, name: &str, read_maps: bool) -> bool {
    read_maps
        && name
            .strip_suffix("_n")
            .or_else(|| name.strip_suffix("_s"))
            .is_some_and(|base| {
                root.contains(&crate::atlas_sources::texture_resource(base, "textures"))
            })
}

impl HudAtlas {
    /// The pack's model shaders that draw in the level.
    pub fn core_models(&self) -> CoreModels {
        CoreModels {
            item: self.model_shaders.has_world_item(),
            entity: self.model_shaders.has_entity(),
        }
    }
    /// Whether a pack's `core/item` draws GUI items.
    pub fn has_item_shader(&self) -> bool {
        self.model_shaders.has_item()
    }
    /// `TextureAtlas.dumpContents` for this atlas: `dir` is `screenshots/debug`,
    /// the folder `TextureUtil.getDebugTexturePath` names.
    pub fn dump_contents(&self, dir: &Path, name: &str) -> std::io::Result<PathBuf> {
        // `pixels()`: the copy `pack_pixels` compressed once the GPU had the
        // atlas, decompressed; vanilla reads the texture back from the GPU.
        let pixels = self.pixels();
        dump_atlas(dir, name, self.width, self.height, &pixels, &self.sprites)
    }

    pub(super) fn next_revision() -> u64 {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }
    /// The atlas's pixels: as built, or uncompressed again after
    /// `pack_pixels` (a renderer being rebuilt).
    pub fn pixels(&self) -> std::borrow::Cow<'_, [u8]> {
        let Some(packed) = self.packed.as_ref().filter(|_| self.pixels.is_empty()) else {
            return std::borrow::Cow::Borrowed(&self.pixels);
        };
        let size = (self.width * self.height * 4) as usize;
        std::borrow::Cow::Owned(
            lz4_flex::decompress_size_prepended(packed.wait())
                .ok()
                .filter(|p| p.len() == size)
                .unwrap_or_else(|| vec![0; size]),
        )
    }
    /// Keep the pixels compressed from now on, once a renderer has them: the
    /// window's GPU holds the atlas, and a copy as built only serves a
    /// renderer made again (another window, a lost device, another graphics
    /// API). They are compressed on a thread of their own; `pixels()` waits
    /// for it.
    pub fn pack_pixels(&mut self) {
        if self.pixels.is_empty() || self.packed.is_some() {
            return;
        }
        let raw = Arc::new(std::mem::take(&mut self.pixels));
        let slot = Arc::new(OnceLock::new());
        let (job_raw, job_slot) = (raw.clone(), slot.clone());
        let spawned = std::thread::Builder::new()
            .name("Atlas packing".into())
            .spawn(move || {
                let _ = job_slot.set(lz4_flex::compress_prepend_size(&job_raw));
            });
        if spawned.is_err() {
            let _ = slot.set(lz4_flex::compress_prepend_size(&raw));
        }
        self.packed = Some(slot);
    }
    /// A sprite, or the missing one when the atlas has no such sprite (an
    /// effect without its icon), as a stitched atlas answers.
    pub fn sprite_or_missing(&self, name: &str) -> Option<Rect> {
        self.sprites
            .get(name)
            .or_else(|| self.sprites.get(MISSING_SPRITE))
            .copied()
    }
    pub fn clear_object_skins(&mut self) {
        self.object_skins.clear();
        self.object_skins_revision = Self::next_revision();
    }
    /// Keep a ready profile skin when another source only has its default.
    pub fn set_object_skin(&mut self, key: String, skin: String) {
        use std::collections::hash_map::Entry;
        if self.object_skins.len() >= 1024 && !self.object_skins.contains_key(&key) {
            self.clear_object_skins();
        }
        match self.object_skins.entry(key) {
            Entry::Occupied(entry)
                if skin.starts_with("entity/player/") && self.sprites.contains_key(entry.get()) => {
            }
            Entry::Occupied(mut entry) => {
                if entry.get() != &skin {
                    entry.insert(skin);
                    self.object_skins_revision = Self::next_revision();
                }
            }
            Entry::Vacant(entry) => {
                entry.insert(skin);
                self.object_skins_revision = Self::next_revision();
            }
        }
    }
    /// A font glyph's atlas cell (8x8 GUI pixels) and advance.
    pub fn glyph(&self, ch: char) -> Option<(Rect, f32)> {
        let g = self.font.glyph(ch);
        g.rect.map(|rect| (rect, g.advance))
    }
    /// A font glyph in the default font: its atlas cell (none for blank
    /// glyphs such as the space), its box and advance.
    pub fn glyph_cell(&self, ch: char) -> crate::font::Glyph {
        self.font.glyph(ch)
    }
    pub fn build(root: &ResourceSource) -> Result<Self> {
        Self::build_over(root, root)
    }
    /// The atlas of a resource root that layers packs over `defaults` (the
    /// game's own resources), whose textures give the sprites' GUI sizes.
    pub fn build_over(root: &ResourceSource, defaults: &ResourceSource) -> Result<Self> {
        Self::build_over_with_image(root, defaults, false)
    }
    /// The atlas above, with a slot for a client mod's own image
    /// Packs the shared HUD atlas, reserving the single-slot `MOD_IMAGE_SPRITE` (`horizon/modimage`)
    /// only when `mod_image` says a client mod is loaded, native or wasm.
    pub fn build_over_with_image(
        root: &ResourceSource,
        defaults: &ResourceSource,
        mod_image: bool,
    ) -> Result<Self> {
        let mut atlas = Self::pack(
            root,
            defaults,
            WALKED_TEXTURE_FOLDERS,
            true,
            mod_image,
            None,
        )?;
        pack_text::load_shaders(&mut atlas, root, defaults);
        if atlas.blit_shader.is_some() && !atlas.gui_sprites.is_empty() {
            atlas.pack_sprite_atlas = pack_sprites::PackSpriteAtlas::new(&atlas);
        }
        atlas.model_shaders = crate::gfx::core_models::ModelShaders::load(root, defaults);
        atlas.sprite_modifiers = std::sync::Arc::new(sprite_modifiers::SpriteModifiers::read(
            root,
            atlas.sprites.keys(),
        ));
        Ok(atlas)
    }
    /// Empty slots written at run time: map textures (game/blocks/maps/mod.rs), the
    /// minimap, a native mod's own image, downloaded skins, world and pack
    /// icons and the on-screen keyboard's text. Their pixels are already zero
    /// in the destination atlas, so keep the source buffers empty and avoid
    /// duplicating the atlas-sized allocation during packing.
    pub(super) fn slots(images: &mut Vec<PackedImage>, trim: (u32, u32), mod_image: bool) {
        for i in 0..MAP_SLOTS {
            let name = map_slot_sprite(i).unwrap_or_default();
            images.push((name.into(), 128, 128, Vec::new()));
        }
        // The minimap extra's image (game/interface/extras.rs).
        images.push((
            MINIMAP_SPRITE.into(),
            crate::minimap::SIZE as u32,
            crate::minimap::SIZE as u32,
            Vec::new(),
        ));
        // A mod's own image (`mod_image`), only when a client mod is loaded.
        if mod_image {
            images.push((
                MOD_IMAGE_SPRITE.into(),
                MOD_IMAGE_SIZE,
                MOD_IMAGE_SIZE,
                Vec::new(),
            ));
        }
        // Downloaded skins (game/interface/scoreboard/mod.rs).
        for i in 0..SKIN_SLOTS {
            images.push((format!("horizon/skin{i}"), 64, 64, Vec::new()));
        }
        for i in 0..TRIM_SLOTS {
            images.push((format!("horizon/trim{i}"), trim.0, trim.1, Vec::new()));
        }
        for i in 0..WORLD_ICON_SLOTS {
            images.push((format!("horizon/world-icon{i}"), 64, 64, Vec::new()));
        }
        for i in 0..PACK_ICON_SLOTS {
            images.push((
                format!("horizon/pack-icon{i}"),
                PACK_ICON_SIZE,
                PACK_ICON_SIZE,
                Vec::new(),
            ));
        }
        // The on-screen keyboard's text and corner masks (ui_theme), rasterized at run time.
        images.push(("horizon/ui-text".into(), 2048, 1024, Vec::new()));
    }
    /// Where skin slot `slot` is: one of `SKIN_SLOTS`, then the quarters of the map slots,
    /// from the last one down, as maps take the first ones.
    pub fn skin_slot(&self, slot: usize) -> Option<Rect> {
        let Some(lent) = slot.checked_sub(SKIN_SLOTS) else {
            return self.sprites.get(&format!("horizon/skin{slot}")).copied();
        };
        let map = MAP_SLOTS.checked_sub(1 + lent / SKINS_PER_MAP_SLOT)?;
        let map = self.sprites.get(map_slot_sprite(map)?)?;
        let (w, h) = ((map.u1 - map.u0) / 2.0, (map.v1 - map.v0) / 2.0);
        let (u, v) = (
            map.u0 + w * (lent % 2) as f32,
            map.v0 + h * (lent / 2 % 2) as f32,
        );
        // Sprites keep a texel between them, these four touch: a 64th of a texel off each
        // side, so that rounding never samples the skin next door.
        let inset = |texels: u32| 1.0 / 64.0 / texels as f32;
        let (du, dv) = (inset(self.width), inset(self.height));
        Some(Rect {
            u0: u + du,
            v0: v + dv,
            u1: u + w - du,
            v1: v + h - dv,
            w: 64,
            h: 64,
        })
    }
    /// Only the font's metrics, for a game that draws nothing (the
    /// integrated or dedicated server): text measures as with the full atlas,
    /// without packing textures or rasterizing glyphs.
    pub fn fonts(root: &ResourceSource) -> Result<Self> {
        let white = Rect {
            u0: 0.0,
            v0: 0.0,
            u1: 1.0,
            v1: 1.0,
            w: 1,
            h: 1,
        };
        Ok(Self {
            pictures: Default::default(),
            revision: Self::next_revision(),
            pixels: Vec::new(),
            packed: None,
            material_maps: Default::default(),
            weather_streaks: Default::default(),
            galactic_widths: [0; 128],
            width: 1,
            height: 1,
            sprites: HashMap::new(),
            gui_sprites: HashMap::new(),
            pack_sprite_atlas: None,
            at_scale_one: HashMap::new(),
            object_skins: HashMap::new(),
            object_skins_revision: Self::next_revision(),
            translucent: HashSet::new(),
            flags: HashMap::new(),
            sprite_animations: Vec::new(),
            font: crate::font::Font::metrics(root),
            glint: (Vec::new(), 1, 1),
            glint_armor: (Vec::new(), 1, 1),
            text_shaders: Default::default(),
            model_shaders: Default::default(),
            lines_shader: None,
            sky_shader: None,
            stars_shader: None,
            sunrise_shader: None,
            water_shader: None,
            lightmap_shader: None,
            blit_shader: None,
            gui_shader: None,
            sprite_modifiers: Default::default(),
            random_textures: Default::default(),
            emissive: Arc::default(),
            blinks: Default::default(),
            white,
            dynamic_sprites: HashMap::new(),
            edition_palette: None,
        })
    }
    /// The boot screen's atlas, before any pack loads: the theme's run-time
    /// glyphs (`horizon/ui-text`), a white sprite and the glyph rows over
    /// transparent black. Nothing from a pack: the boot screen draws with
    /// the theme's bundled faces, so the font here has no sheets to read.
    pub fn boot() -> Self {
        let (width, height) = (1024, 1024);
        let text_rows = 512;
        let glyph_top = text_rows + 4;
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        // The white sprite the fills and the font's underline pass sample.
        for row in 0..4 {
            let at = ((text_rows + row) * width * 4) as usize;
            pixels[at..at + 16].fill(255);
        }
        let rect = |u0: u32, v0: u32, u1: u32, v1: u32, w: u32, h: u32| Rect {
            u0: u0 as f32 / width as f32,
            v0: v0 as f32 / height as f32,
            u1: u1 as f32 / width as f32,
            v1: v1 as f32 / height as f32,
            w,
            h,
        };
        let mut sprites = HashMap::new();
        sprites.insert(
            "horizon/white".into(),
            rect(0, text_rows, 4, glyph_top, 4, 4),
        );
        sprites.insert(
            "horizon/ui-text".into(),
            rect(0, 0, width, text_rows, width, text_rows),
        );
        let white = sprites["horizon/white"];
        Self {
            pictures: Default::default(),
            revision: Self::next_revision(),
            font: crate::font::Font::load(
                &crate::resource_source::ResourceSource::default(),
                &sprites,
                &pixels,
                (width, height),
                (glyph_top, height - glyph_top),
                white,
            ),
            material_maps: Default::default(),
            weather_streaks: Default::default(),
            galactic_widths: galactic_widths(&sprites, &pixels, width, height),
            pixels,
            packed: None,
            width,
            height,
            sprites,
            gui_sprites: HashMap::new(),
            pack_sprite_atlas: None,
            at_scale_one: HashMap::new(),
            translucent: HashSet::new(),
            flags: HashMap::new(),
            object_skins: HashMap::new(),
            object_skins_revision: Self::next_revision(),
            sprite_animations: Vec::new(),
            glint: (vec![0; 4], 1, 1),
            glint_armor: (vec![0; 4], 1, 1),
            white,
            text_shaders: Default::default(),
            model_shaders: Default::default(),
            lines_shader: None,
            sky_shader: None,
            stars_shader: None,
            sunrise_shader: None,
            water_shader: None,
            lightmap_shader: None,
            blit_shader: None,
            gui_shader: None,
            sprite_modifiers: Default::default(),
            random_textures: Default::default(),
            emissive: Default::default(),
            blinks: Default::default(),
            dynamic_sprites: HashMap::new(),
            edition_palette: None,
        }
    }
    /// Shelf placements of `images` (tallest first) in the narrowest atlas
    /// width from 4096 up that keeps the atlas, glyph rows included, within
    /// `max` texels a side; and the first row free for glyphs. High-resolution
    /// packs fill a 4096-wide atlas past what GPUs allow (Faithful 64x needs
    /// 32768 rows); vanilla's stitcher fails the reload when its atlases don't
    /// fit, and the packs are then turned off (`Minecraft.clearResourcePacksOnError`).
    /// A width where the plain shelves (each image after the last) leave too
    /// much unused is tried again with each image in the first shelf with
    /// room: a pack of thousands of mixed sizes (server packs with custom
    /// items) fits where the shelves' ragged ends would not.
    pub(super) fn layout(
        images: &[PackedImage],
        pinned: &HashSet<String>,
        max: u32,
    ) -> Result<(u32, Vec<(u32, u32)>, u32)> {
        // Identical images share one place: a modpack's thousands of textures repeat (a mod
        // copies vanilla's, recolours share a template, variants of a block differ in no
        // pixel). Only the sizes are laid out; each repeat gets its first copy's place, so
        // the repeats' sprites draw the same texels from the same rect.
        let (shells, first) = Self::deduplicated(images, pinned);
        let (width, placements, glyph_region) = Self::layout_unique(&shells, max)?;
        let placements = first.iter().map(|&i| placements[i]).collect();
        Ok((width, placements, glyph_region))
    }
    /// The images that are not repeats of an earlier one, as empty-pixel shells of their
    /// sizes (all a layout reads), and for each image the shell holding its place. Run-time
    /// slots (no pixels yet) and `pinned` sprites are never shared.
    pub(super) fn deduplicated(
        images: &[PackedImage],
        pinned: &HashSet<String>,
    ) -> (Vec<PackedImage>, Vec<usize>) {
        use std::hash::Hasher;
        let mut shells: Vec<PackedImage> = Vec::new();
        let mut first = Vec::with_capacity(images.len());
        // (width, height, hash of the pixels) -> (shell, the image it stands for)
        let mut seen: HashMap<(u32, u32, u64), Vec<(usize, usize)>> = HashMap::new();
        for (at, (name, w, h, data)) in images.iter().enumerate() {
            let mut place = None;
            if !data.is_empty() && !pinned.contains(name) {
                let mut hasher = crate::fast_hash::FxHasher::default();
                hasher.write(data);
                let same = seen.entry((*w, *h, hasher.finish())).or_default();
                place = same
                    .iter()
                    .find(|(_, image)| images[*image].3 == *data)
                    .map(|(shell, _)| *shell);
                if place.is_none() {
                    same.push((shells.len(), at));
                }
            }
            first.push(place.unwrap_or_else(|| {
                shells.push((String::new(), *w, *h, Vec::new()));
                shells.len() - 1
            }));
        }
        (shells, first)
    }
    pub(super) fn layout_unique(
        images: &[PackedImage],
        max: u32,
    ) -> Result<(u32, Vec<(u32, u32)>, u32)> {
        let mut width = 4096.min(max);
        loop {
            let wide_enough = images.iter().all(|i| i.1 < width);
            if wide_enough {
                // The skyline fills the room beside a tall image that a shelf leaves
                // empty (one 64x6400 animation strip made the tallest shelf 6400 rows
                // high for a single row of sprites, and a full pack's atlas 8192x15360
                // where 8192x9216 holds it), but some sets of sizes stack lower on
                // shelves: the shortest layout that fits, the skyline on a tie.
                let best = [
                    Self::skyline(images, width),
                    Self::shelves(images, width, false),
                    Self::shelves(images, width, true),
                ]
                .into_iter()
                .filter(|(_, glyph_region)| {
                    let rows = glyph_region + GLYPH_ROWS;
                    // `pack` rounds the height up to a multiple of `ROW_STEP`.
                    rows <= max && atlas_bytes(width, rows.next_multiple_of(ROW_STEP)).is_some()
                })
                .min_by_key(|&(_, glyph_region)| glyph_region);
                if let Some((placements, glyph_region)) = best {
                    return Ok((width, placements, glyph_region));
                }
            }
            if width >= max {
                let texels: u64 = images.iter().map(|i| u64::from(i.1) * u64::from(i.2)).sum();
                return Err(format!(
                    "the textures ({} images, {texels} texels) do not fit a {max}x{max} atlas of at most 1 GiB",
                    images.len()
                )
                .into());
            }
            width = (width * 2).min(max);
        }
    }
    /// Bottom-left skyline placement of `images` (in the order given, tallest first) at one
    /// width: each image goes where its top ends lowest (then leftmost) over the skyline of
    /// what is placed, with the same one texel of room right of and below it as a shelf
    /// leaves. The placements and the first row below everything, as [`Self::shelves`].
    pub(super) fn skyline(images: &[PackedImage], width: u32) -> (Vec<(u32, u32)>, u32) {
        // Each segment of the skyline: its first column, the row below which it is filled, its width.
        struct Level {
            x: u32,
            y: u32,
            w: u32,
        }
        let mut sky = vec![Level {
            x: 0,
            y: 0,
            w: width,
        }];
        let mut placements = Vec::with_capacity(images.len());
        let mut bottom = 1;
        for (_, w, h, _) in images {
            let (rw, rh) = (w + 1, h + 1);
            // (the row the image would end at, its column, the segment it starts at)
            let mut best: Option<(u32, u32, usize)> = None;
            for i in 0..sky.len() {
                let x = sky[i].x;
                if x + rw > width {
                    break;
                }
                let (mut y, mut covered, mut j) = (0, 0, i);
                while covered < rw {
                    y = y.max(sky[j].y);
                    covered += sky[j].w;
                    j += 1;
                }
                if best.is_none_or(|(top, bx, _)| (y + rh, x) < (top, bx)) {
                    best = Some((y + rh, x, i));
                }
            }
            // The width was checked by the caller: some segment always takes the image.
            let (top, x, i) = best.unwrap_or((0, 0, 0));
            placements.push((x, top - rh));
            bottom = bottom.max(top);
            let end = x + rw;
            let mut j = i;
            while j < sky.len() && sky[j].x + sky[j].w <= end {
                j += 1;
            }
            if j < sky.len() && sky[j].x < end {
                let cut = end - sky[j].x;
                sky[j].x += cut;
                sky[j].w -= cut;
            }
            sky.splice(i..j, [Level { x, y: top, w: rw }]);
            if i + 1 < sky.len() && sky[i + 1].y == sky[i].y {
                sky[i].w += sky[i + 1].w;
                sky.remove(i + 1);
            }
            if i > 0 && sky[i - 1].y == sky[i].y {
                sky[i - 1].w += sky[i].w;
                sky.remove(i);
            }
        }
        (placements, bottom)
    }
    /// `layout`'s shelves at one width: the placements and the first row below
    /// them. `first_fit` puts an image in the first shelf that is tall enough
    /// and has room, instead of only the last one.
    pub(super) fn shelves(
        images: &[PackedImage],
        width: u32,
        first_fit: bool,
    ) -> (Vec<(u32, u32)>, u32) {
        // Each shelf: its top row, its height (its first image's) and the next free column.
        let mut shelves: Vec<(u32, u32, u32)> = Vec::new();
        let mut placements = Vec::with_capacity(images.len());
        for (_, w, h, _) in images {
            let open = if first_fit {
                shelves.iter().position(|s| s.1 >= *h && s.2 + w < width)
            } else {
                shelves
                    .len()
                    .checked_sub(1)
                    .filter(|&i| shelves[i].1 >= *h && shelves[i].2 + w < width)
            };
            let i = open.unwrap_or_else(|| {
                let top = shelves.last().map_or(0, |s| s.0 + s.1 + 1);
                shelves.push((top, *h, 0));
                shelves.len() - 1
            });
            placements.push((shelves[i].2, shelves[i].0));
            shelves[i].2 += w + 1;
        }
        let glyph_region = shelves.last().map_or(1, |s| s.0 + s.1 + 1);
        (placements, glyph_region)
    }
    /// Pack the textures under these folders of `textures/`, and for the
    /// `full` atlas the generated sprites and the run-time slots too, within
    /// `atlas_limit_override` texels a side when one is given (a test's
    /// explicit limit), otherwise the GPU's texture limit, at most
    /// [`MAX_ATLAS_SIZE`]: the device is awaited only once the threaded
    /// decoding below is done, so decoding runs beside the GPU opening.
    pub(super) fn pack(
        root: &ResourceSource,
        defaults: &ResourceSource,
        folders: &[&str],
        full: bool,
        mod_image: bool,
        atlas_limit_override: Option<u32>,
    ) -> Result<Self> {
        let textures = "assets/minecraft/textures";
        let mut files = Vec::new();
        for folder in folders {
            walk(root, &format!("{textures}/{folder}"), &mut files);
        }
        if folders.contains(&"font") {
            let mut seen: HashSet<String> = files.iter().cloned().collect();
            files.extend(
                bitmap_font_textures(root)
                    .into_iter()
                    .filter(|p| seen.insert(p.clone())),
            );
        }
        // Native and content resources may use any namespace in the resolved pack.
        for namespace in root
            .namespaces("assets")
            .into_iter()
            .filter(|namespace| namespace != "minecraft")
        {
            for folder in ["entity", "mob_effect", "particle", "gui", "painting"] {
                if ((folder == "entity" || folder == "mob_effect") && folders.contains(&folder))
                    || (folder == "particle" && folders.contains(&"particle"))
                    || (folder == "painting" && folders.contains(&"painting"))
                    || (folder == "gui" && full)
                {
                    walk(
                        root,
                        &format!("assets/{namespace}/textures/{folder}"),
                        &mut files,
                    );
                }
            }
        }
        files.retain(|p| !menu_pictures::menu_picture_only(p));
        // OptiFine random entity variants and custom entity models' textures, under the names
        // their scans give them (those outside `textures/` are `<ns>:optifine/...`). Every
        // extra base texture comes first, so a companion beside any of them pairs the same
        // way: a CEM texture's `_e` and `_blink` beside it, and its blink frames' own `_e`.
        let random_textures = if folders.contains(&"entity") {
            horizon_optifine::random_textures::RandomTextures::scan(root)
        } else {
            Default::default()
        };
        // The PNGs beside a `.jem` under `optifine/cem/` or `emf/cem/`: no `textures/` walk
        // reaches them, and a model's own texture is one the atlas has to pack.
        let cem_files: Vec<(String, String)> = if folders.contains(&"entity") {
            horizon_optifine::cem::files::texture_files(root)
        } else {
            Vec::new()
        };
        let extra_bases = || {
            random_textures.files().chain(
                cem_files
                    .iter()
                    .map(|(file, name)| (file.as_str(), name.as_str())),
            )
        };
        let mut blinks = if folders.contains(&"entity") {
            horizon_optifine::blink::Blinks::scan(root, &random_textures)
        } else {
            Default::default()
        };
        if folders.contains(&"entity") {
            blinks.pair_beside(root, extra_bases());
        }
        let emissive = std::sync::Arc::new(if folders.contains(&"entity") {
            let mut e = horizon_optifine::emissive::Emissive::scan(root, &random_textures);
            e.pair_beside(root, extra_bases().chain(blinks.files()));
            e
        } else {
            Default::default()
        });
        let mut named: HashMap<String, String> = HashMap::new();
        let extra = extra_bases().chain(emissive.files()).chain(blinks.files());
        for (file, name) in extra {
            named.insert(file.to_owned(), name.to_owned());
        }
        // A companion the scans paired budgets with the overlays, never as a model texture.
        let companions: HashSet<String> = emissive
            .files()
            .chain(blinks.files())
            .map(|(file, _)| file.to_owned())
            .collect();
        let cem_textures = cem_base_textures(&cem_files, &companions);
        // The layer `root` resolves over: `decode_one` reads a shadowed texture's
        // default size there, and the budget gate reads the same one.
        let shadow = if defaults.same_generation(root) {
            root.underlay()
        } else {
            Some(defaults)
        };
        if !named.is_empty() {
            // A pack's variants and model textures can't grow the shared atlas past what a GPU
            // takes: every one (those beside their texture too) counts, the random variants
            // before the model textures and both before overlays and blink frames, by name
            // within each; those past the budget stay out (their mobs wear the texture itself),
            // not the whole pack.
            let mut kept = budgeted(
                root,
                shadow,
                &named,
                named.keys(),
                &companions,
                &cem_textures,
                RANDOM_TEXELS,
            );
            // A dropped texture takes its companions with it, walked and named alike: nothing
            // would draw an overlay or a blink frame of a texture the atlas left out.
            let orphans = orphaned_companions(&named, &companions, &kept, &emissive.suffix);
            kept.retain(|p| !orphans.contains(p));
            if kept.len() < named.len() {
                log::warn!(
                    "{} entity textures left out of the atlas: too big, or past its budget",
                    named.len() - kept.len()
                );
            }
            files.retain(|p| (!named.contains_key(p) || kept.contains(p)) && !orphans.contains(p));
            // Those beside their texture are walked already.
            let walked: HashSet<&String> = files.iter().collect();
            let mut extra: Vec<String> = kept
                .iter()
                .filter(|p| !walked.contains(p))
                .cloned()
                .collect();
            extra.sort();
            files.extend(extra);
        }
        // A texture's LabPBR maps, as decoded (width, height, RGBA8), for shader packs.
        type Maps = [Option<(u32, u32, Vec<u8>)>; 2];
        let read_maps = full && crate::sprites::labpbr_maps();
        type Decoded = (
            PackedImage,
            Option<TextureFlags>,
            Option<(u32, u32)>,
            bool,
            Option<Box<Maps>>,
            bool,
        );
        let sprite_name = |path: &String| -> Option<String> {
            if let Some(name) = named.get(path) {
                return Some(name.clone());
            }
            let name = path.strip_suffix(".png")?;
            if let Some(relative) = name.strip_prefix("assets/minecraft/textures/") {
                Some(relative.to_owned())
            } else {
                let (namespace, relative) =
                    name.strip_prefix("assets/")?.split_once("/textures/")?;
                Some(format!("{namespace}:{relative}"))
            }
        };
        // Model textures are packed at any size, so size them all from their headers before
        // decoding: a pack with more than any atlas holds decodes its largest ones smaller.
        let model_sizes: Vec<_> = files
            .iter()
            .filter_map(|path| {
                let name = sprite_name(path).filter(|name| model_texture(name))?;
                // A map is held with its texture, so the two are sized as one.
                if is_companion_map(root, &name, read_maps) {
                    return None;
                }
                let mut sizes = vec![packed_size(root, path)?.0];
                if read_maps && let Some(stem) = path.strip_suffix(".png") {
                    let maps = ["_n", "_s"].map(|s| png_size(root, &format!("{stem}{s}.png")));
                    sizes.extend(maps.into_iter().flatten());
                }
                Some((path.clone(), name, sizes))
            })
            .collect();
        let smaller = decode_sizes(&model_sizes, MAX_ATLAS_TEXELS);
        let decode_one = |path: &String| -> Option<Decoded> {
            let name = sprite_name(path)?;
            // How often this file's image and its maps are halved.
            let planned = smaller.get(path).copied();
            // LabPBR's maps beside a texture are the world's (sprites.rs), not images to draw.
            // Only while they are read: otherwise the names are ordinary images.
            if is_companion_map(root, &name, read_maps) {
                return None;
            }
            // A texture the pack cannot decode keeps the default it shadows: the
            // player skin whose file fails keeps the first-person arm drawable
            // (#15523), as vanilla draws the default skin there. The default is the
            // same resource read from `defaults`, and an mcmeta comes with whichever
            // source the image came from. A caller that layers packs over the game's
            // own resources passes the resolved overlay as its own `defaults`, as both
            // production call sites do: the default is then the layer that overlay was
            // resolved over (`ResourceSource::underlay`), not the broken file again.
            let gui = is_gui_sprite(&name);
            let decode = |source: &ResourceSource, path: &str| -> Result<_> {
                let image = decode_resource(source, path)?;
                let mcmeta = source.read_to_string(&format!("{path}.mcmeta")).ok();
                let animation = animation_of(mcmeta.as_deref());
                // A still sprite keeps its whole image, whatever its folder or shape.
                let frames = animation.is_some();
                let (w, h, pixels) = if frames {
                    first_frame(image, animation.as_ref())
                } else {
                    image
                };
                let flags = mcmeta.as_deref().and_then(TextureFlags::from_mcmeta);
                if gui && !gui_sprite_fits_atlas(w, h, flags.as_ref().is_some_and(|f| f.blur)) {
                    return Err(format!("{w}x{h} cannot fit the shared atlas").into());
                }
                Ok(((w, h, pixels), flags, frames, animation.is_some()))
            };
            let (source, path, decoded, defaulted) = match decode(root, path) {
                Ok(decoded) => (root, path.clone(), decoded, false),
                Err(e) => {
                    let shadowed = crate::atlas_sources::texture_resource(&name, "textures");
                    match shadow
                        .and_then(|source| decode(source, &shadowed).ok().map(|d| (source, d)))
                    {
                        Some((source, decoded)) => {
                            log::warn!("GUI texture {path}: {e}; used the default's {name}");
                            (source, shadowed, decoded, true)
                        }
                        None => {
                            log::warn!("skipped GUI texture {path}: {e}");
                            return None;
                        }
                    }
                }
            };
            let ((w, h, pixels), flags, frames, animated) = decoded;
            // The default texture's size, when a pack's differs from it. A sprite
            // that fell back to the default is at that size already: the broken
            // file's header must not give it another one. Read the layer the
            // pack resolved over (`shadow`, as the decode fallback does): the
            // callers pass the resolved overlay itself as `defaults`, so
            // `defaults` would answer a replaced texture with the pack's own
            // file and a hi-res pack would draw its pixel size everywhere.
            let gui_size = png_size(
                if defaulted {
                    source
                } else {
                    shadow.unwrap_or(defaults)
                },
                &crate::atlas_sources::texture_resource(&name, "textures"),
            )
            .map(|(dw, dh)| {
                let side = dw.min(dh);
                if frames { (side, side) } else { (dw, dh) }
            })
            .filter(|&size| size != (w, h));
            // Vanilla particle atlases accept sprites of any size.
            let particle = name.starts_with("particle/") || name.contains(":particle/");
            let (gw, gh) = if particle {
                (0, 0)
            } else {
                gui_size.unwrap_or((w, h))
            };
            let maps = read_maps
                .then(|| {
                    let stem = path.strip_suffix(".png")?;
                    let maps: Maps = ["_n", "_s"]
                        .map(|suffix| decode_resource(root, &format!("{stem}{suffix}.png")).ok());
                    maps.iter().any(Option::is_some).then(|| Box::new(maps))
                })
                .flatten();
            let font = name.starts_with("font/") && gw <= MAX_PACKED_WIDTH;
            let admitted = gui || font || model_texture(&name) || fits_packed(gw, gh);
            // Shrink to the planned size, keeping the logical one and the maps in step.
            let (mut w, mut h, mut pixels, mut gui_size, mut maps) = (w, h, pixels, gui_size, maps);
            if let Some(times) = planned {
                for map in maps.iter_mut().flat_map(|m| m.iter_mut()).flatten() {
                    let (mw, mh) = halved_times((map.0, map.1), times);
                    *map = (mw, mh, scaled(&map.2, (map.0, map.1), (mw, mh)));
                }
            }
            if let Some(times) = planned.filter(|_| !defaulted) {
                let (nw, nh) = halved_times((w, h), times);
                gui_size = gui_size.or(Some((w, h)));
                pixels = scaled(&pixels, (w, h), (nw, nh));
                (w, h) = (nw, nh);
            }
            admitted.then_some((
                (name, w, h, pixels),
                flags,
                gui_size,
                animated,
                maps,
                gui && defaulted,
            ))
        };
        let threads = std::thread::available_parallelism().map_or(2, |n| n.get());
        // The ones to shrink are decoded one at a time, so their full sizes are never all held.
        let (large, others): (Vec<_>, Vec<_>) = files
            .into_iter()
            .partition(|path| smaller.contains_key(path));
        let chunk = others.len().div_ceil(threads).max(1);
        let mut decoded: Vec<_> = std::thread::scope(|scope| {
            let handles: Vec<_> = others
                .chunks(chunk)
                .map(|part| {
                    scope.spawn(move || part.iter().filter_map(decode_one).collect::<Vec<_>>())
                })
                .collect();
            handles
                .into_iter()
                .flat_map(|h| h.join().unwrap_or_default())
                .collect()
        });
        decoded.extend(large.iter().filter_map(decode_one));
        let mut flags = HashMap::new();
        let mut gui_sizes = HashMap::new();
        let mut animated: Vec<String> = Vec::new();
        let mut animated_sources: HashMap<String, String> = HashMap::new();
        let mut images: Vec<PackedImage> = Vec::with_capacity(decoded.len());
        let mut maps: HashMap<String, Box<Maps>> = HashMap::new();
        let mut default_gui_animations = HashSet::new();
        for (image, image_flags, gui_size, is_animated, image_maps, default_gui) in decoded {
            if let Some(m) = image_maps {
                maps.insert(image.0.clone(), m);
            }
            if let Some(f) = image_flags {
                flags.insert(image.0.clone(), f);
            }
            if let Some(size) = gui_size {
                gui_sizes.insert(image.0.clone(), size);
            }
            if is_animated {
                if default_gui {
                    default_gui_animations.insert(image.0.clone());
                }
                animated.push(image.0.clone());
            }
            images.push(image);
        }
        let mut cit_names = HashSet::new();
        let mut gui_sprite_keys = HashMap::new();
        if full {
            let more = gui_sprite::atlas_sprites(root, &images, true);
            images.extend(more.images);
            animated.extend(more.animated);
            animated_sources = more.animated_sources;
            gui_sprite_keys = more.gui_sprites;
            // A generated sprite keeps the generation the pack resolved over as
            // its logical size, as a walked file's gui_size does: the pack's
            // own hi-res source (a paletted permutation's palette, a renamed
            // texture) is no logical size. The defaults' own generation names
            // every sprite they generate; a sprite only the pack generates
            // keeps its own size.
            let generation = if defaults.same_generation(root) {
                root.underlay()
            } else {
                Some(defaults)
            };
            if let Some(generation) = generation {
                let default_generated = gui_sprite::atlas_sprites(generation, &[], false);
                for (name, w, h, _) in default_generated.images {
                    gui_sizes.entry(name).or_insert((w, h));
                }
            }
            for (image, image_flags, is_animated) in cit_sprites(root, &images) {
                cit_names.insert(image.0.clone());
                if let Some(f) = image_flags {
                    flags.insert(image.0.clone(), f);
                }
                if is_animated {
                    animated.push(image.0.clone());
                }
                images.push(image);
            }
        }
        // The title screen's "JAVA EDITION" banner reads "RUST EDITION".
        // Without horizon-extras the original static banner is retained; with it, the
        // live overlay is also disabled when a pack claims LIVE_SPRITE.
        let extras_enabled =
            crate::options_ui::HORIZON_EXTRAS.load(std::sync::atomic::Ordering::Relaxed);
        let live_edition = extras_enabled
            && !images
                .iter()
                .any(|i| i.0 == crate::title_edition::LIVE_SPRITE);
        let edition_palette = if extras_enabled
            && let Some(edition) = images
                .iter_mut()
                .find(|i| i.0 == crate::title_edition::SPRITE)
            && let Some((pixels, palette)) =
                crate::title_edition::rust_edition_with_palette(edition.1, edition.2, &edition.3)
        {
            edition.3 = pixels;
            live_edition.then_some(palette)
        } else {
            None
        };
        if edition_palette.is_some() {
            images.push((
                crate::title_edition::LIVE_SPRITE.into(),
                crate::title_edition::LIVE_WIDTH as u32,
                crate::title_edition::LIVE_HEIGHT as u32,
                Vec::new(),
            ));
        }
        images.push(("horizon/white".into(), 4, 4, vec![255; 64]));
        // The controller's art, unless a pack brought its own (walked above, as a mod's GUI
        // textures are).
        for image in crate::pad_glyph::images().chain(crate::mark_sprite::image()) {
            if !images.iter().any(|i| i.0 == image.0) {
                images.push(image);
            }
        }
        // The controller art filtered to the size a view at GUI scale 1 draws it (the
        // sprite a pack replaces included): the packed art is twice that, and nearest
        // sampling halves it at scale 1, dropping the thin strokes of a pack's art.
        let (scale_one, scale_one_names) = crate::pad_glyph::scale_one_images(&images, &animated);
        images.extend(scale_one);
        if full {
            // Official Recipes artwork from Just Enough Items, under MIT.
            for (name, png) in crate::jei_sprites::SPRITES {
                let (width, height, rgba) = decode_bytes(png)?;
                images.push((format!("horizon/jei/{name}"), width, height, rgba));
            }
            Self::slots(&mut images, crate::trims::slot_size(root), mod_image);
            images.push((MISSING_SPRITE.into(), 16, 16, missing_image()));
        }
        // Blurred sprites are sampled linearly in the atlas (screen.wgsl): a
        // border wrapped from their own edges keeps the filter off their
        // neighbours, as repeat addressing of their own texture would.
        let mut bordered = std::collections::HashSet::new();
        for image in &mut images {
            if flags.get(&image.0).is_some_and(|f: &TextureFlags| f.blur) {
                *image = wrap_border(image);
                bordered.insert(image.0.clone());
            }
        }
        if full {
            let (width, height, rgba) =
                decode_bytes(include_bytes!("../jei_recipes/config_button.png"))?;
            images.push(("horizon/recipes/settings".to_owned(), width, height, rgba));
        }
        images.sort_by(|a, b| b.2.cmp(&a.2).then(b.1.cmp(&a.1)));
        // Only now, once the threaded decoding above is done, wait for the
        // device (as block-texture planning does), so the atlas is laid out
        // for the GPU it will be uploaded to without serializing decoding
        // behind the GPU opening. An explicit limit (a test's) needs no wait.
        let atlas_limit = atlas_limit_override.unwrap_or_else(|| {
            crate::gfx::await_adapter();
            atlas_limit()
        });
        // Sprites written after packing (animations) or read by place with something of their
        // own (material maps, a sampler from `blur` or `clamp`) never share one.
        let sampled = flags.iter().filter(|(_, f)| **f != TextureFlags::default());
        let pinned: HashSet<String> = (animated.iter().chain(maps.keys()))
            .chain(sampled.map(|(name, _)| name))
            .cloned()
            .collect();
        let (width, placements, glyph_region) = Self::layout_shrinking_largest(
            &mut images,
            &mut animated,
            &mut gui_sizes,
            &cit_names,
            |images| reducible_model_sprites(root, images, &bordered),
            &pinned,
            atlas_limit,
        )
        .or_else(|error| -> Result<_> {
            let (keep, bitmap_fonts) = full_size_sprites(root, &images, &bordered);
            let capped = Self::layout_capping_mod_textures(
                &mut images,
                &mut gui_sizes,
                &keep,
                &mod_namespaces(),
                &pinned,
                atlas_limit,
            );
            if let Ok(layout) = capped {
                log::warn!(
                    "reduced the resolution of mods' HUD textures to keep the resource packs: {error}"
                );
                return Ok(layout);
            }
            if let Ok(layout) =
                Self::layout_reducing_hires(&mut images, &gui_sizes, &pinned, atlas_limit)
            {
                log::warn!(
                    "reduced the pack's high-resolution sprites toward their logical sizes to keep the resource pack: {error}"
                );
                return Ok(layout);
            }
            let layout = Self::layout_halving(
                &mut images,
                &mut gui_sizes,
                &bordered,
                &keep,
                &bitmap_fonts,
                &pinned,
                atlas_limit,
            )?;
            log::warn!(
                "halved the larger HUD sprites to fit a {atlas_limit}x{atlas_limit} atlas and keep the resource pack: {error}"
            );
            Ok(layout)
        })?;
        let places: HashSet<&(u32, u32)> = placements.iter().collect();
        log::info!(
            "Horizon: HUD atlas packing: {} images in {} places ({} repeats share one)",
            images.len(),
            places.len(),
            images.len() - places.len()
        );
        // Not a power of two: the default resources need 4776 rows, so 4864, not 8192.
        let height = (glyph_region + GLYPH_ROWS).next_multiple_of(ROW_STEP);
        let bytes = atlas_bytes(width, height)
            .ok_or_else(|| format!("a {width}x{height} atlas is past the 1 GiB limit"))?;
        let mut pixels = vec![0u8; bytes];
        let mut sprites = HashMap::new();
        let mut at_scale_one = HashMap::new();
        let mut translucent = HashSet::new();
        for ((name, w, h, data), (px, py)) in images.iter().zip(placements) {
            if data
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| p[3] != 0 && p[3] != 255)
            {
                translucent.insert(name.clone());
            }
            if !data.is_empty() {
                for row in 0..*h {
                    let src = &data[(row * w * 4) as usize..((row + 1) * w * 4) as usize];
                    let dst = (((py + row) * width + px) * 4) as usize;
                    pixels[dst..dst + (w * 4) as usize].copy_from_slice(src);
                }
            }
            let b = u32::from(bordered.contains(name));
            let (px, py, w, h) = (px + b, py + b, w - 2 * b, h - 2 * b);
            // A sprite's logical size is its rect's: the region the UVs cover,
            // past the wrapped border, whatever the default named.
            let (gw, gh) = gui_sizes.get(name).copied().unwrap_or((w, h));
            let rect = Rect {
                u0: px as f32 / width as f32,
                v0: py as f32 / height as f32,
                u1: (px + w) as f32 / width as f32,
                v1: (py + h) as f32 / height as f32,
                w: gw,
                h: gh,
            };
            // The scale-1 copy is kept apart from `sprites`: only the glyph that draws
            // it looks it up, and nothing else may take it for a texture of its own.
            match scale_one_names.get(name) {
                Some(base) => at_scale_one.insert(base.clone(), rect),
                None => sprites.insert(name.clone(), rect),
            };
        }
        // Every animated sprite animates: the packed strip is the raw first
        // frame, while the mcmeta's frame list may start anywhere, so each
        // animation's frame(0) overwrites its atlas rect before drawing.
        let mut loaded = crate::sprites::Sprites::new(root.clone());
        let mut default_sprites = None;
        let mut sprite_animations = Vec::new();
        animated.sort();
        for name in animated {
            let Some(rect) = sprites.get(&name).copied() else {
                continue;
            };
            // Another namespace's sprite is named with it (`lobby:item/...`).
            let source_name = animated_sources
                .get(&name)
                .map_or(name.as_str(), String::as_str);
            let id = if source_name.contains(':') {
                source_name.to_owned()
            } else {
                format!("minecraft:{source_name}")
            };
            let loader = if default_gui_animations.contains(&name) {
                let Some(shadow) = shadow else { continue };
                default_sprites.get_or_insert_with(|| crate::sprites::Sprites::new(shadow.clone()))
            } else {
                &mut loaded
            };
            let Ok(layer) = loader.insert(&id) else {
                continue;
            };
            let Some(animation) = loader.animations.iter().find(|a| a.layer == layer).cloned()
            else {
                continue;
            };
            let (tw, th) = rect.texels((width, height));
            let image = animation.resized_pixels(animation.frame(0), tw, th);
            let x = (rect.u0 * width as f32).round() as usize;
            let y = (rect.v0 * height as f32).round() as usize;
            let row_bytes = tw as usize * 4;
            for row in 0..th as usize {
                let dst = ((y + row) * width as usize + x) * 4;
                let src = row * row_bytes;
                pixels[dst..dst + row_bytes].copy_from_slice(&image[src..src + row_bytes]);
            }
            sprite_animations.push((rect, animation));
        }
        // Each mapped texture's maps at its size in the atlas, paged.
        let material_maps = if maps.is_empty() {
            Default::default()
        } else {
            let mapped: Vec<crate::paged_maps::SpriteMaps> = maps
                .iter()
                .filter_map(|(name, m)| {
                    let rect = sprites.get(name)?;
                    let (tw, th) = rect.texels((width, height));
                    let x = (rect.u0 * width as f32).round() as u32;
                    let y = (rect.v0 * height as f32).round() as u32;
                    Some(crate::paged_maps::SpriteMaps {
                        rect: [x, y, tw, th],
                        maps: m.each_ref().map(|map| {
                            let (mw, mh, pixels) = map.as_ref()?;
                            crate::paged_maps::fit(pixels, (*mw, *mh), (tw, th))
                        }),
                    })
                })
                .collect();
            crate::paged_maps::build((width, height), &mapped, atlas_limit)
        };
        let white = sprites["horizon/white"];
        let glint = Self::glint_texture(root, defaults, "enchanted_glint_item");
        let glint_armor = Self::glint_texture(root, defaults, "enchanted_glint_armor");
        let font = crate::font::Font::load_over(
            root,
            defaults,
            &sprites,
            &pixels,
            (width, height),
            (glyph_region, height - glyph_region),
            white,
        );
        let gui_sprites: HashMap<String, Option<Rect>> = gui_sprite_keys
            .into_iter()
            .map(|(gui_id, packed_key)| {
                (
                    gui_id,
                    packed_key.and_then(|key| sprites.get(&key).copied()),
                )
            })
            .collect();
        Ok(Self {
            pictures: std::sync::Mutex::new(pictures::Cache::new(root, defaults)),
            revision: Self::next_revision(),
            material_maps: std::sync::Arc::new(material_maps),
            weather_streaks: crate::weather::atlas_streaks(
                &pixels,
                (width, height),
                |name| sprites.get(name).copied(),
                |r| (sprite_animations.iter()).any(|(a, _)| [a.u0, a.v0] == [r.u0, r.v0]),
            ),
            galactic_widths: galactic_widths(&sprites, &pixels, width, height),
            pixels,
            packed: None,
            width,
            height,
            sprites,
            gui_sprites,
            pack_sprite_atlas: None,
            at_scale_one,
            object_skins: HashMap::new(),
            object_skins_revision: Self::next_revision(),
            translucent,
            flags,
            sprite_animations,
            glint,
            glint_armor,
            text_shaders: Default::default(),
            model_shaders: Default::default(),
            lines_shader: None,
            sky_shader: None,
            stars_shader: None,
            sunrise_shader: None,
            water_shader: None,
            lightmap_shader: None,
            blit_shader: None,
            gui_shader: None,
            sprite_modifiers: Default::default(),
            random_textures,
            emissive,
            blinks,
            font,
            white,
            dynamic_sprites: HashMap::new(),
            edition_palette,
        })
    }
    /// `misc/<name>.png` on its own, or a transparent texel if the resource
    /// pack lacks it.
    pub(super) fn glint_texture(
        root: &ResourceSource,
        defaults: &ResourceSource,
        name: &str,
    ) -> (Vec<u8>, u32, u32) {
        let relative = format!("assets/minecraft/textures/misc/{name}.png");
        let source = if root.contains(&relative) {
            root
        } else {
            defaults
        };
        decode_resource(source, &relative)
            .map_or((vec![0; 4], 1, 1), |(w, h, pixels)| (pixels, w, h))
    }
}
