impl Sprites {
    /// [`Sprites::insert`] without the missing-texture fallback: a file that doesn't load is an
    /// error, and nothing is added.
    pub fn try_insert(&mut self, name: &str) -> Result<u32> {
        // A name an earlier `insert` recorded the missing texture for did not load, even
        // though `layers` now holds a layer for it.
        if self.failed.contains(name) || self.dropped.contains(name) {
            return Err(format!("{name} did not load").into());
        }
        match self.layers.get(name) {
            Some(layer) => Ok(*layer),
            None => self.load(name, None),
        }
    }
    /// The names whose layer is the missing texture's, failed loads and capacity drops alike:
    /// callers that must refuse an unloaded sprite (a fluid look's) read this instead of
    /// trusting [`Sprites::layers`] alone.
    pub fn missing_sprites(&self) -> std::collections::HashSet<String> {
        self.failed.union(&self.dropped).cloned().collect()
    }
    /// Load a sprite id or resource file only when its PNG fits the byte limit,
    /// including cached layers. The checked bytes are reused when decoding.
    pub fn try_insert_limited(&mut self, name: &str, max: u64) -> Result<u32> {
        let source = self.source.clone();
        let bytes = Self::limited_png(&source, name, max)?;
        match self.layers.get(name) {
            Some(layer) => Ok(*layer),
            None => self.load(name, Some(&bytes)),
        }
    }
    fn limited_png<'a>(
        source: &'a ResourceSource,
        name: &str,
        max: u64,
    ) -> Result<std::borrow::Cow<'a, [u8]>> {
        let path = if name.contains(':') {
            crate::atlas_sources::texture_resource(name, "textures")
        } else {
            name.to_owned()
        };
        Ok(source.read_limited_cow(&path, max)?)
    }
    /// Like `insert`, but refuses unreadable or oversized PNG data before decoding.
    pub fn insert_limited(&mut self, name: &str, max: u64) -> Result<u32> {
        if self.dropped.contains(name) {
            return Ok(self.overflow_layer());
        }
        let source = self.source.clone();
        let bytes = Self::limited_png(&source, name, max)?;
        if let Some(layer) = self.layers.get(name) {
            return Ok(*layer);
        }
        let loaded = self.load(name, Some(&bytes));
        self.or_missing(name, loaded)
    }
    /// The layer of a texture, added on first use. A texture that is missing
    /// or does not load (a resource pack's filter or a broken file) becomes
    /// vanilla's missing texture, as in a stitched atlas.
    pub fn insert(&mut self, name: &str) -> Result<u32> {
        if let Some(layer) = self.layers.get(name) {
            return Ok(*layer);
        }
        if self.dropped.contains(name) {
            return Ok(self.overflow_layer());
        }
        let loaded = self.load(name, None);
        self.or_missing(name, loaded)
    }
    fn or_missing(&mut self, name: &str, loaded: Result<u32>) -> Result<u32> {
        match loaded {
            Ok(layer) => Ok(layer),
            Err(e) => {
                self.failed.insert(name.to_owned());
                // `MissingTextureAtlasSprite.getLocation()`: vanilla models name the
                // missing texture on purpose (block/air.json's particle), #853.
                if name != "minecraft:missingno" {
                    log::warn!("Horizon: using the missing texture for {name}: {e}");
                }
                // Past the renderer's layers, the shared missing texture.
                let layer = if self.full() {
                    self.overflow_layer()
                } else {
                    self.push_missing()?
                };
                self.layers.insert(name.to_owned(), layer);
                Ok(layer)
            }
        }
    }
    /// A new layer of vanilla's missing texture (`MissingTextureAtlasSprite.generateMissingImage`:
    /// 16x16, magenta and black quarters), under no name.
    fn push_missing(&mut self) -> Result<u32> {
        let frame: Vec<u8> = (0..SPRITE_SIZE * SPRITE_SIZE)
            .flat_map(|i| {
                let (x, y) = (i % SPRITE_SIZE, i / SPRITE_SIZE);
                if (y < SPRITE_SIZE / 2) ^ (x < SPRITE_SIZE / 2) {
                    [248, 0, 248, 255]
                } else {
                    [0, 0, 0, 255]
                }
            })
            .collect();
        let layer = u32::try_from(self.native.len())?;
        self.opaque.push(true);
        self.translucent.push(false);
        self.mips.push(crate::mipmap::Settings::default());
        self.native.push((SPRITE_SIZE, Arc::new(vec![frame]), 0));
        self.alpha_prefix.push(std::sync::OnceLock::new());
        self.native_charges.push(0);
        Ok(layer)
    }
    /// A solid `SPRITE_SIZE` x `SPRITE_SIZE` opaque white layer registered under `name`, added on
    /// first use. Used when a fluid look has no sprite and needs a flat tinted block-array layer.
    pub fn insert_flat(&mut self, name: &str) -> Result<u32> {
        // Only a layer this made is the flat layer: a resource texture under the same name
        // keeps its own layer and must not supply the synthetic white frame.
        if let Some(&layer) = self.flat_layers.get(name) {
            return Ok(layer);
        }
        let layer = if self.full() {
            self.failed.insert(name.to_owned());
            self.overflow_layer()
        } else {
            let frame = vec![255u8; (SPRITE_SIZE * SPRITE_SIZE * 4) as usize];
            let layer = u32::try_from(self.native.len())?;
            self.opaque.push(true);
            self.translucent.push(false);
            self.mips.push(crate::mipmap::Settings::default());
            self.native.push((SPRITE_SIZE, Arc::new(vec![frame]), 0));
            self.native_charges.push(0);
            self.flat_layers.insert(name.to_owned(), layer);
            layer
        };
        self.layers.insert(name.to_owned(), layer);
        Ok(layer)
    }
    /// Whether one more layer would pass [`max_layers`] (keeping room for the shared missing
    /// texture's own).
    fn full(&self) -> bool {
        self.native.len() + usize::from(self.overflow_layer.is_none()) >= max_layers()
    }
    /// Fit a loader's textures (`names`, about to be inserted) within [`max_layers`], with
    /// room left for later loaders: past it the GPU arrays can't hold them and the game
    /// would not start. The mod namespaces with the most new textures give theirs up first,
    /// in reverse name order, until the rest fit; the missing texture stands in for them.
    /// Vanilla's textures are never given up. A pack that fits is left as it is.
    pub fn plan_within_capacity<'a>(&mut self, names: impl IntoIterator<Item = &'a str>) {
        let names: Vec<&str> = names.into_iter().collect();
        // Only textures this would newly insert count against the arrays known so far: a
        // name repeated by several models, or already planned, takes no new layer.
        let new: std::collections::BTreeSet<&str> = names
            .iter()
            .copied()
            .filter(|n| !self.layers.contains_key(*n) && !self.dropped.contains(*n))
            .collect();
        // Past the arrays known so far, the boot renderer opening beside this load may report
        // an adapter that binds more (#21509): wait for it rather than give textures up.
        if self.native.len() + new.len() > max_layers().saturating_sub(LATE_LAYERS) {
            crate::gfx::await_adapter();
        }
        self.plan_within(names, max_layers().saturating_sub(LATE_LAYERS));
    }
    fn plan_within<'a>(&mut self, names: impl IntoIterator<Item = &'a str>, capacity: usize) {
        let new: std::collections::BTreeSet<&str> = names
            .into_iter()
            .filter(|n| !self.layers.contains_key(*n) && !self.dropped.contains(*n))
            .collect();
        let mut over = (self.native.len() + new.len()).saturating_sub(capacity);
        if over == 0 {
            return;
        }
        // The missing texture's own layer.
        over += usize::from(self.overflow_layer.is_none());
        let mut by_namespace: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for name in &new {
            match name.split_once(':') {
                Some((ns, _)) if ns != "minecraft" => {
                    by_namespace.entry(ns).or_default().push(name)
                }
                _ => {}
            }
        }
        let mut namespaces: Vec<_> = by_namespace.into_iter().collect();
        namespaces.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.0.cmp(b.0)));
        let mut given_up = Vec::new();
        // Each name keeps a layer, the missing texture's: geometry that finds its sprites by
        // name (`sprite_layers`, a native mod's section geometry) draws the checkerboard
        // instead of leaving the face out.
        let missing = self.overflow_layer();
        for (ns, names) in namespaces {
            if over == 0 {
                break;
            }
            let take = names.len().min(over);
            for name in names.iter().rev().take(take) {
                self.dropped.insert((*name).to_owned());
                self.layers.insert((*name).to_owned(), missing);
            }
            over -= take;
            given_up.push(format!("{ns} ({take})"));
        }
        log::warn!(
            "Horizon: block textures past the {} layers the renderer draws from; \
             the missing texture stands in for {}",
            max_layers(),
            given_up.join(", ")
        );
    }
    /// The missing texture layer the textures past [`max_layers`] share, under no name of its
    /// own.
    fn overflow_layer(&mut self) -> u32 {
        if let Some(layer) = self.overflow_layer {
            return layer;
        }
        let layer = self.push_missing().unwrap_or(0);
        self.overflow_layer = Some(layer);
        layer
    }
    /// Decode the textures about to be inserted: sprite names, or resource paths outside
    /// `textures/` (as [`Sprites::insert_file`] takes them). Nothing takes a layer until insert,
    /// so callers still set their order. Cache hits are skipped; a failed or deferred prefetch
    /// follows the usual on-demand insert path.
    pub fn prefetch<'a>(&mut self, names: impl IntoIterator<Item = &'a str>) {
        if self.ready_bytes >= self.memory.ready {
            return;
        }
        let names: Vec<&str> = names
            .into_iter()
            .filter(|name| {
                !self.layers.contains_key(*name)
                    && !self.dropped.contains(*name)
                    && !self.ready.contains_key(*name)
                    && self.disk.as_ref().is_none_or(|d| d.get(name).is_none())
            })
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        // Each lane holds one encoded input at a time, using the resource source's
        // existing read limits. Decoded working buffers have their own shared budget.
        let workers = PREFETCH_WORKERS
            .min(horizon_threads::worker_count())
            .min(names.len());
        let next = AtomicUsize::new(0);
        let used = AtomicUsize::new(self.ready_bytes);
        let decoded = crate::par::par_map(&[(); PREFETCH_WORKERS][..workers], |_| {
            let mut ready = Vec::new();
            while used.load(Ordering::Relaxed) < self.memory.ready {
                let Some(&name) = names.get(next.fetch_add(1, Ordering::Relaxed)) else {
                    break;
                };
                let mut reserved = 0;
                let decoded =
                    Self::decode(&self.source, name, None, self.memory.sheet, |_, peak, _| {
                        if used
                            .try_update(Ordering::Relaxed, Ordering::Relaxed, |bytes| {
                                bytes.checked_add(peak).filter(|&n| n <= self.memory.ready)
                            })
                            .is_ok()
                        {
                            reserved = peak;
                            true
                        } else {
                            false
                        }
                    });
                match decoded {
                    Ok(decoded) => {
                        let retained = Decoded::named_bytes(name) + decoded.heap_bytes();
                        used.fetch_sub(reserved - retained, Ordering::Relaxed);
                        ready.push((name, decoded));
                    }
                    Err(_) => {
                        used.fetch_sub(reserved, Ordering::Relaxed);
                    }
                }
            }
            ready
        });
        self.ready_bytes = used.into_inner();
        self.ready.extend(
            decoded
                .into_iter()
                .flatten()
                .map(|(name, decoded)| (name.to_owned(), decoded)),
        );
    }
    fn take_ready(&mut self, name: &str) -> Option<Decoded> {
        let decoded = self.ready.remove(name)?;
        self.ready_bytes -= Decoded::named_bytes(name) + decoded.heap_bytes();
        Some(decoded)
    }
    fn load(&mut self, name: &str, png: Option<&[u8]>) -> Result<u32> {
        // Custom Item Textures' files are outside `textures/`, which the disk cache's
        // fingerprint covers: like `insert_file`'s, they skip it.
        let use_disk = !name.starts_with("horizon_cit:") && name.contains(':');
        if use_disk && let Some(cached) = self.disk.as_ref().and_then(|d| d.get(name)) {
            return self.register(name, cached.clone());
        }
        if !name.contains(':') && png.is_none() && !self.ready.contains_key(name) {
            return Err("invalid sprite identifier".into());
        }
        let decoded = self.take_or_decode(name, png)?;
        if use_disk && let Some(disk) = &mut self.disk {
            disk.insert(name, decoded.clone());
        }
        self.register(name, decoded)
    }
    /// The layer of a texture outside `textures/` (an OptiFine pack's connected-texture tile),
    /// named by its resource path and added on first use. Unlike [`Sprites::insert`], a texture
    /// that does not load is an error: the caller drops what needed it. Such files bypass the
    /// disk cache, whose fingerprint covers only `textures/`.
    pub fn insert_file(&mut self, resource: &str) -> Result<u32> {
        if let Some(layer) = self.layers.get(resource) {
            return Ok(*layer);
        }
        let decoded = self.take_or_decode(resource, None)?;
        self.register(resource, decoded)
    }
    fn take_or_decode(&mut self, name: &str, png: Option<&[u8]>) -> Result<Decoded> {
        if let Some(decoded) = self.take_ready(name) {
            return Ok(decoded);
        }
        let can_alias = !self.still.is_empty() && !self.apart.contains(name);
        let remaining = self.memory.native - self.native_bytes;
        Self::decode(
            &self.source,
            name,
            png,
            self.memory.sheet,
            |retained, _, may_alias| retained <= remaining || (may_alias && can_alias),
        )
    }
    /// The tiles of the texture `name` (`ns:path`) cut into a `columns` x `rows` grid, row by
    /// row from the top left: a Fusion connecting texture's sheet. Each tile is its own layer
    /// (named `fusion/<ns>/<path>#<tile>`); a fully transparent one is `None`, as Fusion skips
    /// empty tiles. Tiles are square, as wide as a column. An animated sheet's frames are whole
    /// grids one below the other, or with `per_tile` each cell is a column of its tile's frames.
    /// The sheet's own layer, if models already show it, shows its first tile from then on.
    pub fn insert_tiles(
        &mut self,
        name: &str,
        (columns, rows): (u32, u32),
        per_tile: bool,
    ) -> Result<Vec<Option<u32>>> {
        let path = crate::atlas_sources::texture_resource(name, "textures");
        let metadata = match self.source.read_to_string(&format!("{path}.mcmeta")) {
            Ok(text) => Some(crate::packs::first_json::<
                BTreeMap<String, Box<serde_json::value::RawValue>>,
            >(text.as_bytes())?),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        let animation = metadata
            .as_ref()
            .and_then(|m| m.get("animation"))
            .map(|v| v.get().to_owned());
        // The sheet's `texture` section is each tile's.
        let texture = texture_section(metadata.as_ref());
        let strategy = texture
            .as_ref()
            .and_then(|t| t["mipmap_strategy"].as_str())
            .and_then(crate::mipmap::Strategy::parse)
            .unwrap_or_default();
        let alpha_cutoff_bias = texture
            .as_ref()
            .and_then(|t| t["alpha_cutoff_bias"].as_f64())
            .unwrap_or(0.0) as f32;
        let (width, height, pixels) = read_rgba(&self.source, &path)?;
        let side = width / columns.max(1);
        // How far down the next frame of a tile is, and the next row of tiles.
        let (frame_step, row_step) = match per_tile {
            true => (side, height / rows.max(1)),
            false => (rows * side, side),
        };
        let frames = match per_tile {
            true => row_step / side.max(1),
            false => height / frame_step.max(1),
        };
        let whole = match per_tile {
            true => height % rows.max(1) == 0 && row_step % side.max(1) == 0,
            false => height % frame_step.max(1) == 0,
        };
        if side == 0 || frames == 0 || width % columns.max(1) != 0 || !whole {
            return Err(format!("{name} isn't a {columns} x {rows} grid of square tiles").into());
        }
        let tiles = (0..columns * rows)
            .map(|tile| {
                let frames: Vec<Vec<u8>> = (0..frames)
                    .map(|f| {
                        let (x, y) = (
                            tile % columns * side,
                            tile / columns * row_step + f * frame_step,
                        );
                        (y..y + side)
                            .flat_map(|row| {
                                let start = ((row * width + x) * 4) as usize;
                                pixels[start..start + side as usize * 4].iter().copied()
                            })
                            .collect()
                    })
                    .collect();
                let alphas = || frames.iter().flat_map(|f| f.iter().skip(3).step_by(4));
                if alphas().all(|&a| a == 0) {
                    return Ok(None);
                }
                let decoded = Decoded {
                    side,
                    frame_size: [side, side],
                    animation: animation.clone().filter(|_| frames.len() > 1),
                    strategy,
                    alpha_cutoff_bias,
                    has_transparent: alphas().any(|&a| a == 0),
                    opaque: alphas().all(|&a| a == 255),
                    translucent: alphas().any(|&a| a != 0 && a != 255),
                    frames: Arc::new(frames),
                };
                let tile_name = format!("fusion/{}#{tile}", name.replace(':', "/"));
                self.register(&tile_name, decoded).map(Some)
            })
            .collect::<Result<Vec<_>>>()?;
        // Where Fusion doesn't draw the sheet (items, other models), the lone tile rather than
        // the whole sheet squeezed square, whose size would set every layer's.
        if let (Some(&own), Some(&first)) = (self.layers.get(name), tiles.iter().flatten().next())
            && Some(own) != self.overflow_layer
        {
            self.show_as(own, first);
        }
        Ok(tiles)
    }
    /// Layer `layer` shows what `source` does, and is no longer the layer of its old pixels.
    fn show_as(&mut self, layer: u32, source: u32) {
        self.still.retain(|_, l| *l != layer);
        let (l, s) = (layer as usize, source as usize);
        let old_frames = Arc::clone(&self.native[l].1);
        let old_charge = std::mem::take(&mut self.native_charges[l]);
        self.native[l] = self.native[s].clone();
        if let Some(slot) = self.alpha_prefix.get_mut(l) {
            *slot = std::sync::OnceLock::new();
        }
        match self.shapes.get(&source).copied() {
            Some(shape) => self.shapes.insert(layer, shape),
            None => self.shapes.remove(&layer),
        };
        self.opaque[l] = self.opaque[s];
        self.translucent[l] = self.translucent[s];
        self.mips[l] = self.mips[s];
        if let Some(maps) = self.pbr.get(&source).cloned() {
            self.pbr.insert(layer, maps);
        } else {
            self.pbr.remove(&layer);
        }
        self.animations.retain(|a| a.layer != layer);
        if old_charge > 0 {
            if let Some(other) = self
                .native
                .iter()
                .position(|(_, frames, _)| Arc::ptr_eq(frames, &old_frames))
            {
                self.native_charges[other] += old_charge;
            } else {
                let retained_by_anim = self.animations.iter().any(|a| {
                    matches!(&a.frames, AnimationFrames::Raw(frames) if Arc::ptr_eq(frames, &old_frames))
                });
                if !retained_by_anim {
                    self.native_bytes -= old_charge;
                }
            }
        }
        if let Some(animation) = self.animations.iter().find(|a| a.layer == source) {
            let animation = SpriteAnimation {
                layer,
                ..animation.clone()
            };
            self.animations.push(animation);
        }
    }
    /// Read and decode one texture and its `.mcmeta`.
    fn decode(
        source: &ResourceSource,
        name: &str,
        png: Option<&[u8]>,
        sheet_limit: usize,
        admit: impl FnOnce(usize, usize, bool) -> bool,
    ) -> Result<Decoded> {
        // `texture_resource`, so Custom Item Textures' `horizon_cit:` sprites find their file.
        let resource;
        let path: &str = if name.contains(':') {
            resource = crate::atlas_sources::texture_resource(name, "textures");
            &resource
        } else {
            name
        };
        let owned;
        let png = match png {
            Some(bytes) => bytes,
            None => {
                // One read of the prepared/loose file or archive entry. The archive's
                // cumulative read budget still applies.
                owned = source.read_limited(path, MAX_SPRITE_PNG_BYTES)?;
                &owned
            }
        };
        let (canvas_width, canvas_height) =
            crate::hud::png_bytes_size(png).ok_or("invalid sprite PNG header")?;
        let rgba_bytes = u64::from(canvas_width)
            .checked_mul(u64::from(canvas_height))
            .and_then(|area| area.checked_mul(4))
            .filter(|&size| size != 0 && size <= sheet_limit as u64)
            .ok_or_else(|| {
                format!(
                    "a {canvas_width}x{canvas_height} PNG exceeds the sprite decoded size limit"
                )
            })? as usize;
        let mut decoder = png::Decoder::new_with_limits(
            std::io::Cursor::new(png),
            png::Limits {
                bytes: SPRITE_PNG_SCRATCH_BYTES,
            },
        );
        decoder.ignore_checksums(true);
        // Sprite pixels do not use PNG text or colour profiles.
        decoder.set_ignore_text_chunk(true);
        decoder.set_ignore_iccp_chunk(true);
        decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
        let reader = decoder.read_info()?;
        let (png_width, png_height) = reader
            .info()
            .frame_control
            .as_ref()
            .map_or((canvas_width, canvas_height), |frame| {
                (frame.width, frame.height)
            });
        let output_size = reader
            .output_buffer_size()
            .filter(|&size| size <= rgba_bytes)
            .ok_or("invalid sprite PNG size")?;
        let metadata =
            match source.read_limited(&format!("{path}.mcmeta"), MAX_SPRITE_METADATA_BYTES) {
                Ok(bytes) => Some(crate::packs::first_json::<
                    BTreeMap<String, Box<serde_json::value::RawValue>>,
                >(&bytes)?),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => return Err(error.into()),
            };
        let animation_text = metadata
            .as_ref()
            .and_then(|v| v.get("animation"))
            .map(|v| v.get().to_owned());
        let animation = animation_text
            .as_deref()
            .map(AnimationMetadata::from_json)
            .transpose()?;
        // Size the frames and reserve their memory before inflating PNG pixels.
        let (width, height) = if let Some(animation) = &animation {
            let [width, height] =
                animation.frame_size(i32::try_from(png_width)?, i32::try_from(png_height)?);
            (u32::try_from(width)?, u32::try_from(height)?)
        } else {
            (png_width, png_height)
        };
        if width == 0
            || height == 0
            || !png_width.is_multiple_of(width)
            || !png_height.is_multiple_of(height)
        {
            return Err(format!("sprite {name} has invalid frame dimensions").into());
        }
        let columns = png_width / width;
        let count = columns * (png_height / height);
        // A frame size from `.mcmeta` can cut a valid image into millions of frames, each its
        // own allocation (and a clip as long); refuse before any is made.
        if count > MAX_SPRITE_FRAMES {
            return Err(format!(
                "sprite {name} has {count} frames, more than the {MAX_SPRITE_FRAMES} allowed"
            )
            .into());
        }
        let rgba = png_width as usize * png_height as usize * 4;
        // RGBA can reuse the canvas allocation for a single frame. Other formats need
        // a second buffer for conversion; multi-frame sprites allocate the split frames.
        let rgba_output = reader.output_color_type().0 == png::ColorType::Rgba;
        let (pixels, scratch) = match (count == 1, rgba_output) {
            (true, true) => (output_size, 0),
            (true, false) | (false, true) => (rgba, output_size),
            (false, false) => (rgba, output_size.max(rgba)),
        };
        let retained = pixels
            + count as usize * std::mem::size_of::<Vec<u8>>()
            + animation_text.as_ref().map_or(0, String::capacity);
        let native = native_colour_bytes(retained, animation.as_ref(), count as usize);
        if native > MAX_SPRITE_STORAGE_BYTES {
            return Err("sprite frame storage exceeds the decoded size limit".into());
        }
        let peak = retained + scratch + Decoded::named_bytes(name);
        let may_alias = count == 1 && animation.is_none();
        if !admit(native, peak, may_alias) {
            return Err("sprite decoded bytes exceed the remaining colour sprite budget".into());
        }
        let (_, _, pixels) = decode_rgba_frame(reader, vec![0; output_size])?;
        // Keep the decoded frames rectangular until layout knows the atlas size. Neither
        // prefetch nor registration allocates their hypothetical full native squares.
        let side = width.max(height);
        let mut has_transparent = false;
        let mut opaque = true;
        let mut translucent = false;
        for p in pixels.as_chunks::<4>().0 {
            let a = p[3];
            if a == 0 {
                has_transparent = true;
                opaque = false;
            } else if a != 255 {
                translucent = true;
                opaque = false;
            }
            if has_transparent && translucent {
                break;
            }
        }
        // The frames keep their own shape: together exactly the decoded image's pixels.
        let frames = if count == 1 {
            vec![pixels]
        } else if columns == 1 {
            let frame_bytes = width as usize * height as usize * 4;
            let mut frames = Vec::with_capacity(count as usize);
            frames.extend(
                pixels
                    .chunks_exact(frame_bytes)
                    .take(count as usize)
                    .map(<[u8]>::to_vec),
            );
            frames
        } else {
            let mut frames = Vec::with_capacity(count as usize);
            let row_bytes = width as usize * 4;
            let stride = png_width as usize * 4;
            for index in 0..count {
                let x = (index % columns * width) as usize * 4;
                let y = (index / columns * height) as usize;
                let mut frame = Vec::with_capacity(width as usize * height as usize * 4);
                for row in 0..height as usize {
                    let start = (y + row) * stride + x;
                    frame.extend_from_slice(&pixels[start..start + row_bytes]);
                }
                frames.push(frame);
            }
            frames
        };
        let texture = texture_section(metadata.as_ref());
        Ok(Decoded {
            side,
            frame_size: [width, height],
            frames: Arc::new(frames),
            animation: animation_text,
            strategy: texture
                .as_ref()
                .and_then(|t| t["mipmap_strategy"].as_str())
                .and_then(crate::mipmap::Strategy::parse)
                .unwrap_or_default(),
            alpha_cutoff_bias: texture
                .as_ref()
                .and_then(|t| t["alpha_cutoff_bias"].as_f64())
                .unwrap_or(0.0) as f32,
            has_transparent,
            opaque,
            translucent,
        })
    }
}
