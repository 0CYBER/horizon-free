#[derive(Clone)]
enum AnimationFrames {
    Raw(Arc<Vec<Vec<u8>>>),
    Packed(Arc<PackedFrames>),
}
struct PackedFrames {
    frame_lens: Vec<usize>,
    compressed: Vec<u8>,
    /// Decompressed lazily if [`SpriteAnimation::pixels`] is ever called after
    /// [`SpriteAnimation::pack`] (for example, on renderer rebuild after device loss).
    unpacked: std::sync::OnceLock<Vec<Vec<u8>>>,
}
impl PackedFrames {
    fn compress(frames: &[Vec<u8>]) -> Self {
        let frame_lens: Vec<usize> = frames.iter().map(Vec::len).collect();
        let total: usize = frame_lens.iter().sum();
        let mut flat = Vec::with_capacity(total);
        for frame in frames {
            flat.extend_from_slice(frame);
        }
        let mut compressed = lz4_flex::compress_prepend_size(&flat);
        compressed.shrink_to_fit();
        Self {
            frame_lens,
            compressed,
            unpacked: std::sync::OnceLock::new(),
        }
    }
    fn frames(&self) -> &[Vec<u8>] {
        self.unpacked.get_or_init(|| {
            let expected: usize = self.frame_lens.iter().sum();
            let raw = lz4_flex::decompress_size_prepended(&self.compressed)
                .ok()
                .filter(|b| b.len() == expected)
                .unwrap_or_else(|| vec![0; expected]);
            let mut out = Vec::with_capacity(self.frame_lens.len());
            let mut offset = 0;
            for &len in &self.frame_lens {
                out.push(raw[offset..offset + len].to_vec());
                offset += len;
            }
            out
        })
    }
}
impl AnimationFrames {
    fn len(&self) -> usize {
        match self {
            Self::Raw(frames) => frames.len(),
            Self::Packed(packed) => packed.frame_lens.len(),
        }
    }
    fn pixels(&self, frame: usize) -> &[u8] {
        match self {
            Self::Raw(frames) => &frames[frame],
            Self::Packed(packed) => &packed.frames()[frame],
        }
    }
    fn is_packed(&self) -> bool {
        matches!(self, Self::Packed(_))
    }
    fn ram_bytes(&self) -> usize {
        match self {
            Self::Raw(frames) => frames.iter().map(Vec::capacity).sum(),
            Self::Packed(packed) => {
                let base = packed.compressed.capacity()
                    + packed.frame_lens.capacity() * std::mem::size_of::<usize>();
                let unpacked = packed
                    .unpacked
                    .get()
                    .map_or(0, |v| v.iter().map(Vec::capacity).sum());
                base + unpacked
            }
        }
    }
    #[cfg(test)]
    fn raw_arc(&self) -> Option<&Arc<Vec<Vec<u8>>>> {
        match self {
            Self::Raw(frames) => Some(frames),
            Self::Packed(_) => None,
        }
    }
}

#[derive(Clone)]
pub struct SpriteAnimation {
    pub layer: u32,
    frames: AnimationFrames,
    clip: Arc<AnimationClip>,
    materials: [Option<Arc<Vec<Vec<u8>>>>; 2],
    /// The frames' width and height when they are not square; `None` for square frames. Frames
    /// stay as decoded: [`SpriteAnimation::frame_at`] makes a frame's square at any size.
    shape: Option<[u32; 2]>,
}
/// What an animated sprite shows: `frame`, mixed `millis` thousandths of the
/// way towards `next` (0 for a single frame).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameBlend {
    pub frame: usize,
    pub next: usize,
    pub millis: u32,
}
impl SpriteAnimation {
    pub(crate) fn has_materials(&self) -> bool {
        self.materials.iter().any(Option::is_some)
    }
    /// Material categories follow the selected colour frame, without colour interpolation.
    #[cfg(test)]
    pub(crate) fn material_pixels(&self, kind: usize, tick: u64) -> Option<&[u8]> {
        let frames = self.materials[kind].as_ref()?;
        Some(&frames[self.frame(tick) % frames.len()])
    }
    pub(crate) fn material_frames(&self, kind: usize) -> Option<&[Vec<u8>]> {
        self.materials[kind].as_deref().map(Vec::as_slice)
    }
    /// Polytone's `mode` on this animation, when it has one.
    pub fn mode(&self) -> Option<&horizon_assets::animation::ClipMode> {
        self.clip.mode()
    }
    pub fn frame(&self, tick: u64) -> usize {
        self.clip.sample(tick).frame as usize
    }
    /// `SpriteContents.AnimationState.drawToAtlas`: an animation with
    /// `interpolate` mixes the frame with the next one by
    /// `(int)(subFrame / time * 1000)` thousandths; others show the frame.
    pub fn blend(&self, tick: u64) -> FrameBlend {
        self.blend_sample(self.clip.sample(tick))
    }
    /// [`Self::blend`], or what a Polytone `mode` (time of day, weather, an expression) picks
    /// from `inputs` for an animation that has one.
    pub fn blend_with(
        &self,
        tick: u64,
        inputs: Option<&horizon_assets::animation::ModeInputs>,
    ) -> FrameBlend {
        match inputs.and_then(|i| self.clip.sample_mode(i)) {
            Some(sample) => self.blend_sample(sample),
            None => self.blend(tick),
        }
    }
    fn blend_sample(&self, sample: horizon_assets::animation::AnimationSample) -> FrameBlend {
        let frame = sample.frame as usize;
        let next = sample.next_frame as usize;
        if self.clip.interpolates() && sample.interpolation_millis > 0 && next != frame {
            FrameBlend {
                frame,
                next,
                millis: sample.interpolation_millis,
            }
        } else {
            FrameBlend {
                frame,
                next: frame,
                millis: 0,
            }
        }
    }
    /// A frame nearest-resampled to `width` x `height`. A frame that is not square yet reads as
    /// its square (of its longer side) would: the texels the layer will hold.
    pub fn resized_pixels(&self, frame: usize, width: u32, height: u32) -> Vec<u8> {
        let mut scratch = Vec::new();
        let len = self.frame_pixels(frame, width, height, &mut scratch).len();
        if len == 0 {
            return Vec::new();
        }
        if scratch.is_empty() {
            self.pixels(frame).to_vec()
        } else {
            scratch
        }
    }
    /// Returns the frame's RGBA8 bytes at `width` x `height`, borrowing the raw frame directly
    /// when its dimensions already match, or resampling into `scratch` without reallocating it
    /// once large enough.
    pub(crate) fn frame_pixels<'a>(
        &'a self,
        frame: usize,
        width: u32,
        height: u32,
        scratch: &'a mut Vec<u8>,
    ) -> &'a [u8] {
        scratch.clear();
        let source = self.pixels(frame);
        let [fw, fh] = self
            .shape
            .unwrap_or_else(|| [(source.len() / 4).isqrt() as u32; 2]);
        if width == 0 || height == 0 || fw == 0 || fh == 0 {
            return &[];
        }
        if width == fw && height == fh {
            return source;
        }
        if fw == fh && width == height {
            scratch.reserve(width as usize * height as usize * 4);
            resample_into(source, fw, width, scratch);
            return scratch;
        }
        let side = u64::from(fw.max(fh));
        let pick = |i: u32, extent: u32, along: u32| {
            (u64::from(i) * side / u64::from(extent) * u64::from(along) / side) as usize
        };
        let col_map: smallvec::SmallVec<[usize; 64]> =
            (0..width).map(|x| pick(x, width, fw)).collect();
        let fw_usize = fw as usize;
        scratch.reserve(width as usize * height as usize * 4);
        for y in 0..height {
            let row = pick(y, height, fh) * fw_usize;
            for &sx in &col_map {
                let offset = (row + sx) * 4;
                scratch.extend_from_slice(&source[offset..offset + 4]);
            }
        }
        scratch
    }
    /// The frames' width and height when they are not square.
    pub(crate) fn frame_shape(&self) -> Option<[u32; 2]> {
        self.shape
    }
    pub fn pixels(&self, frame: usize) -> &[u8] {
        self.frames.pixels(frame)
    }
    /// A frame as its layer shows it at `side` x `side`: its square of its longer side,
    /// nearest-resampled to `side` (the texels squaring then `resample` picked).
    pub fn frame_at(&self, frame: usize, side: u32) -> Vec<u8> {
        let source = self.pixels(frame);
        let [w, h] = self
            .shape
            .unwrap_or_else(|| [(source.len() / 4).isqrt() as u32; 2]);
        region_layer(source, w, [0, 0, w, h], side)
    }
    pub fn frame_count(&self) -> usize {
        self.frames.len()
    }
    /// Whether any texel across all frames has alpha > 252 (`> 0.99`, OIT's
    /// `OIT_FULLY_OPAQUE_ALPHA` threshold).
    pub fn has_opaque_alpha(&self) -> bool {
        (0..self.frame_count())
            .any(|f| self.pixels(f).as_chunks::<4>().0.iter().any(|p| p[3] > 252))
    }
    /// Compress CPU frame buffers with LZ4 once the GPU holds the animation frames.
    /// Subsequent [`Self::pixels`] calls transparently decompress on demand.
    pub fn pack(&mut self) {
        if let AnimationFrames::Raw(frames) = &self.frames {
            self.frames = AnimationFrames::Packed(Arc::new(PackedFrames::compress(frames)));
        }
    }
    /// Whether this animation's CPU frame buffers are LZ4-packed.
    pub fn is_packed(&self) -> bool {
        self.frames.is_packed()
    }
    /// Heap bytes currently retained by this animation's colour frames.
    pub fn frame_ram_bytes(&self) -> usize {
        self.frames.ram_bytes()
    }
}
