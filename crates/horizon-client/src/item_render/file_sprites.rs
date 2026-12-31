use super::*;

// ---------------------------------------------------------------------------
// Sprites for baking
// ---------------------------------------------------------------------------

impl SpriteLookup for FileSprites {
    fn mask(&self, sprite: &str) -> Option<SpriteMask> {
        if let Ok(cache) = self.cache.lock()
            && let Some(hit) = cache.get(sprite)
        {
            return hit.clone();
        }
        let mask = self.load(sprite);
        if let Ok(mut cache) = self.cache.lock() {
            cache.insert(sprite.to_owned(), mask.clone());
        }
        mask
    }
}
pub(super) fn argb_pixels(rgba: &[u8]) -> Vec<u32> {
    rgba.as_chunks::<4>()
        .0
        .iter()
        .map(|p| u32::from_be_bytes([p[3], p[0], p[1], p[2]]))
        .collect()
}
impl FileSprites {
    pub(super) fn translucent(&self, sprite: &str) -> bool {
        if let Ok(cache) = self.translucent.read()
            && let Some(&hit) = cache.get(sprite)
        {
            return hit;
        }
        self.mask(sprite);
        // One with no texture file (the missing sprite) is kept too, or every draw loads it again.
        self.translucent
            .write()
            .is_ok_and(|mut cache| *cache.entry(sprite.to_owned()).or_insert(false))
    }
    pub(super) fn any_translucent(
        &self,
        runs: &[crate::mobs::skin::ItemRun],
        baked: &BakedItemModel,
        sprites: &HashMap<String, Rect>,
    ) -> bool {
        let drawn = |run: &crate::mobs::skin::ItemRun| {
            drawn_sprite(&baked.quads[run.quad].material.sprite, sprites)
        };
        if let Ok(cache) = self.translucent.read() {
            let mut all_known = true;
            for run in runs {
                match cache.get(drawn(run)) {
                    Some(&true) => return true,
                    Some(&false) => {}
                    None => {
                        all_known = false;
                        break;
                    }
                }
            }
            if all_known {
                return false;
            }
        }
        runs.iter().any(|run| self.translucent(drawn(run)))
    }
    fn png(&self, sprite: &str, directory: &str) -> String {
        crate::atlas_sources::texture_resource(sprite, directory)
    }
    pub(super) fn image(&self, sprite: &str, directory: &str) -> Option<(usize, usize, Vec<u32>)> {
        let (w, h, rgba) =
            crate::hud::decode_bytes(&self.root.read(&self.png(sprite, directory)).ok()?).ok()?;
        Some((w as usize, h as usize, argb_pixels(&rgba)))
    }
    fn load(&self, sprite: &str) -> Option<SpriteMask> {
        let png = self.png(sprite, "textures");
        let (iw, ih, argb) = match self.image(sprite, "textures") {
            Some(image) => image,
            None => {
                let p = self.permutations.iter().find_map(|s| s.find(sprite))?;
                let (w, h, mut pixels) = self.image(p.base, "textures")?;
                let (_, _, key) = self.image(p.palette_key, "textures/palettes")?;
                let (_, _, target) = self.image(p.palette, "textures/palettes")?;
                horizon_assets::palette::apply_palette(&mut pixels, &key, &target)?;
                (w, h, pixels)
            }
        };
        let translucent = argb.iter().any(|p| matches!(p >> 24, 1..=254));
        if let Ok(mut cache) = self.translucent.write() {
            cache.insert(sprite.to_owned(), translucent);
        }
        let alpha: Vec<u8> = argb.iter().map(|p| (p >> 24) as u8).collect();
        let animation = self
            .root
            .read_to_string(&format!("{png}.mcmeta"))
            .ok()
            .and_then(|m| serde_json::from_str::<Value>(&m).ok())
            .and_then(|m| m.get("animation").map(Value::to_string))
            .and_then(|a| AnimationMetadata::from_json(&a).ok());
        let (w, h) = match &animation {
            Some(a) => {
                let [w, h] = a.frame_size(iw as i32, ih as i32);
                (w as usize, h as usize)
            }
            None => (iw, ih),
        };
        // SpriteResourceLoader leaves out an image whose size is no multiple of its frame size
        // (the missing sprite stands in), as the atlas does (sprites/loading.rs).
        if w == 0 || h == 0 || !iw.is_multiple_of(w) || !ih.is_multiple_of(h) {
            return None;
        }
        let columns = iw / w;
        let total = columns * (ih / h);
        let clip = animation.and_then(|a| a.clip(total as u32).ok().flatten());
        let frames: Vec<usize> = match clip {
            Some(clip) => {
                let mut unique = Vec::new();
                for (index, _) in clip.sequence() {
                    if !unique.contains(&(*index as usize)) {
                        unique.push(*index as usize);
                    }
                }
                unique
            }
            None => vec![0],
        };
        let frames = frames
            .into_iter()
            .map(|f| {
                let (fx, fy) = (f % columns * w, f / columns * h);
                (0..h)
                    .flat_map(|y| (0..w).map(move |x| (x, y)))
                    .map(|(x, y)| alpha[(fy + y) * iw + fx + x] == 0)
                    .collect()
            })
            .collect();
        Some(SpriteMask {
            width: w,
            height: h,
            frames,
        })
    }
}
