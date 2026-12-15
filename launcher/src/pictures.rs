//! Pictures the launcher draws from the player's disk (screenshots, Home's background), made no
//! bigger than they are drawn, and the byte-capped cache that keeps them.
//!
//! Screenshots can be huge: a high-resolution capture of 32768 × 16384 is 2 GiB once decoded.
//! A PNG is therefore read one row at a time and averaged down as the rows come, so the whole
//! picture is never in memory; other formats are decoded whole only under [`WHOLE_DECODE_MAX`].
//!
//! A picture is made at the size it is drawn ([`drawn_side`]), never above what the GPU's texture
//! atlas holds ([`gpu_limit`]): GPUI's atlas makes a new max-size texture on every frame for a
//! picture that doesn't fit, and never caches it (1 GiB a frame for a 32768 px screenshot).
use std::collections::HashMap;
use std::fs::File;
use std::hash::Hash;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::time::{Duration, Instant};

/// Formats without a row-by-row reader here (JPEG, WebP, interlaced PNG) are decoded whole
/// first; a picture needing more than this is refused rather than decoded.
pub const WHOLE_DECODE_MAX: u64 = 256 << 20;

/// The biggest texture GPUI's atlas makes on Metal and DirectX (a fixed 16384 there; on Linux it is
/// the wgpu device's own limit, [`gpu_limit`]).
pub const ATLAS_MAX: u32 = 16384;

/// Until the GPU has been asked (Linux): wgpu's default limit, which every adapter meets.
const LIMIT_UNKNOWN: u32 = 8192;

static GPU_LIMIT: std::sync::OnceLock<u32> = std::sync::OnceLock::new();

/// The biggest picture side GPUI can hold in its atlas on this machine.
pub fn gpu_limit() -> u32 {
    if cfg!(any(target_os = "linux", target_os = "freebsd")) {
        GPU_LIMIT.get().copied().unwrap_or(LIMIT_UNKNOWN)
    } else {
        ATLAS_MAX
    }
}

/// Asks the GPU for its limit in the background (Linux; elsewhere the atlas has a fixed one).
/// GPUI asks wgpu for a Vulkan or GL adapter and uses its `max_texture_dimension_2d`: this takes
/// the smallest over all of them, whichever GPUI picks.
pub fn probe_gpu_limit() {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    std::thread::spawn(|| {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN | wgpu::Backends::GL,
            flags: wgpu::InstanceFlags::default(),
            backend_options: wgpu::BackendOptions::default(),
            memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
            display: None,
        });
        let adapters = futures_lite::future::block_on(
            instance.enumerate_adapters(wgpu::Backends::VULKAN | wgpu::Backends::GL),
        );
        let limit = adapters
            .iter()
            .map(|a| a.limits().max_texture_dimension_2d)
            .min();
        if let Some(limit) = limit {
            let _ = GPU_LIMIT.set(limit.max(1024));
        }
    });
}

/// The side to make a picture drawn `points` across on a screen of `scale` pixels per point:
/// what the screen shows, rounded up to 256 px (a resize doesn't remake it on every frame), and
/// never more than `limit`, the GPU's ([`gpu_limit`]).
pub fn drawn_side(points: f32, scale: f32, limit: u32) -> u32 {
    let pixels = (points.max(1.) * scale.max(1.)).ceil().min(u32::MAX as f32) as u32;
    pixels.div_ceil(256).saturating_mul(256).min(limit).max(1)
}

/// The size a `w` × `h` picture takes to fit inside `max` × `max`, keeping its shape. Never
/// bigger than the picture itself, never zero.
pub fn fitted(w: u32, h: u32, max: u32) -> (u32, u32) {
    let max = max.max(1);
    if w <= max && h <= max {
        return (w.max(1), h.max(1));
    }
    let scale = max as f64 / w.max(h) as f64;
    let side = |s: u32| ((s as f64 * scale).round() as u32).clamp(1, max);
    (side(w), side(h))
}

/// The side a list's small picture is made at (a pack's `pack.png`, a world's `icon.png`, a
/// listed server's icon): drawn 36 to 48 points across, so sharp up to a scale of about 3, as
/// the mod browser's project icons ([`crate::browser::images::ICON`]).
pub const LIST_PICTURE: u32 = crate::browser::images::ICON;
/// The largest side such a picture is decoded at, and what decoding it may allocate: a mod jar's
/// icon's bounds. Vanilla's world and server icons are 64 × 64, a pack's picture is a few hundred
/// pixels.
const LIST_PICTURE_READ: u32 = 4096;
const LIST_PICTURE_ALLOC: u64 = 64 << 20;

/// A list's small picture from a file's `bytes`: decoded within [`LIST_PICTURE_READ`] pixels a
/// side, scaled to fit [`LIST_PICTURE`], as PNG. None when they aren't a picture within those
/// limits, so GPUI never gets one: a picture wider than the GPU's limit (a 20000 × 1 PNG is under
/// a kilobyte) made GPUI's atlas add a max-size texture on every frame it was drawn.
pub fn list_picture(bytes: Vec<u8>) -> Option<Vec<u8>> {
    crate::browser::images::fit_png(bytes, LIST_PICTURE, LIST_PICTURE_READ, LIST_PICTURE_ALLOC)
}

/// The picture at `path` fitted inside `max` × `max` (see [`fitted`]), as straight RGBA.
pub fn load_fitted(path: &Path, max: u32) -> Result<image::RgbaImage, String> {
    let file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut reader = BufReader::new(file);
    let png = reader
        .fill_buf()
        .map(|head| head.starts_with(b"\x89PNG\r\n\x1a\n"))
        .unwrap_or(false);
    let streamed = match png {
        true => png_fitted(reader, max).map_err(|e| format!("{}: {e}", path.display()))?,
        false => None,
    };
    match streamed {
        Some(image) => Ok(image),
        None => whole_fitted(path, max),
    }
}

/// A non-interlaced PNG averaged down row by row; None for an interlaced one (its rows come in
/// seven passes), which [`whole_fitted`] reads instead.
fn png_fitted(reader: BufReader<File>, max: u32) -> Result<Option<image::RgbaImage>, String> {
    let mut decoder = png::Decoder::new(reader);
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let info = reader.info();
    if info.interlaced {
        return Ok(None);
    }
    let (w, h) = (info.width, info.height);
    let channels = match reader.output_color_type().0 {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        png::ColorType::Indexed => return Err("indexed colours were not expanded".into()),
    };
    let mut shrink = Shrink::new(w, h, max);
    while let Some(row) = reader.next_row().map_err(|e| e.to_string())? {
        shrink.row(row.data(), channels);
    }
    Ok(Some(shrink.finish()))
}

/// Any picture `image` reads, decoded whole (within [`WHOLE_DECODE_MAX`]) and then resized.
fn whole_fitted(path: &Path, max: u32) -> Result<image::RgbaImage, String> {
    use image::ImageDecoder;
    let shown = path.display();
    let mut reader = image::ImageReader::open(path)
        .and_then(|r| r.with_guessed_format())
        .map_err(|e| format!("{shown}: {e}"))?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(WHOLE_DECODE_MAX);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|e| format!("{shown}: {e}"))?;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut picture =
        image::DynamicImage::from_decoder(decoder).map_err(|e| format!("{shown}: {e}"))?;
    picture.apply_orientation(orientation);
    let (w, h) = fitted(picture.width(), picture.height(), max);
    if (w, h) == (picture.width(), picture.height()) {
        return Ok(into_rgba8_reusing(picture));
    }
    if let Some(image) = triangle_banded(&picture, w, h) {
        return Ok(image);
    }
    picture = picture.resize_exact(w, h, image::imageops::FilterType::Triangle);
    Ok(picture.into_rgba8())
}

/// `picture` as RGBA, expanding an 8-bit buffer backwards into its own allocation (grown once)
/// instead of allocating a second whole-image buffer beside it (`into_rgba8` on an RGB picture
/// briefly holds both: 3 bytes a pixel becoming 4). Other pixel types keep `into_rgba8`.
fn into_rgba8_reusing(picture: image::DynamicImage) -> image::RgbaImage {
    let (w, h) = (picture.width(), picture.height());
    let Some(bytes) = (w as usize)
        .checked_mul(h as usize)
        .and_then(|n| n.checked_mul(4))
    else {
        return picture.into_rgba8();
    };
    match picture {
        image::DynamicImage::ImageRgba8(image) => image,
        image::DynamicImage::ImageLuma8(buffer) => {
            expand_rgba(buffer.into_raw(), w, h, bytes, 1, |p| {
                [p[0], p[0], p[0], 255]
            })
        }
        image::DynamicImage::ImageLumaA8(buffer) => {
            expand_rgba(buffer.into_raw(), w, h, bytes, 2, |p| {
                [p[0], p[0], p[0], p[1]]
            })
        }
        image::DynamicImage::ImageRgb8(buffer) => {
            expand_rgba(buffer.into_raw(), w, h, bytes, 3, |p| {
                [p[0], p[1], p[2], 255]
            })
        }
        other => other.into_rgba8(),
    }
}

/// Grows `raw` (pixels of `channels` bytes) to 4 bytes a pixel in place, backwards so each
/// pixel is read before its wider slot overwrites anything.
fn expand_rgba(
    mut raw: Vec<u8>,
    w: u32,
    h: u32,
    bytes: usize,
    channels: usize,
    pixel: impl Fn(&[u8]) -> [u8; 4],
) -> image::RgbaImage {
    // Exact, not `resize`'s amortised growth: growing an RGB buffer by `resize` alone would
    // double its capacity past `bytes` and keep the excess in the returned picture.
    if bytes > raw.len() {
        raw.reserve_exact(bytes - raw.len());
    }
    raw.resize(bytes, 0);
    for i in (0..bytes / 4).rev() {
        let rgba = pixel(&raw[i * channels..i * channels + channels]);
        raw[i * 4..i * 4 + 4].copy_from_slice(&rgba);
    }
    image::RgbaImage::from_raw(w, h, raw).expect("expanded buffer is exactly w * h * 4 bytes")
}

/// The Triangle resize `whole_fitted` needs, one output row at a time: `image`'s separable
/// resize first makes an `Rgba32F` (16 bytes a pixel) copy of the whole picture at the new
/// height, then a resized copy in the source type, then `into_rgba8` another. Here only one
/// vertically resized row (`w` pixels of `f32`) is live, and pixels are written straight as
/// RGBA. The sums run in `image`'s order (down the rows of each column, then across the row),
/// so the rounded bytes are identical. None for pixel types not covered (16-bit, float), whose
/// callers keep `resize_exact`.
fn triangle_banded(
    picture: &image::DynamicImage,
    new_w: u32,
    new_h: u32,
) -> Option<image::RgbaImage> {
    let (raw, channels, alpha): (&[u8], usize, bool) = match picture {
        image::DynamicImage::ImageLuma8(b) => (b.as_raw(), 1, false),
        image::DynamicImage::ImageLumaA8(b) => (b.as_raw(), 2, true),
        image::DynamicImage::ImageRgb8(b) => (b.as_raw(), 3, false),
        image::DynamicImage::ImageRgba8(b) => (b.as_raw(), 4, true),
        _ => return None,
    };
    let (w, h) = (picture.width(), picture.height());
    if w == 0 || h == 0 || new_w == 0 || new_h == 0 {
        return None;
    }
    let out_len = (new_w as usize)
        .checked_mul(new_h as usize)?
        .checked_mul(4)?;
    let mut out = vec![0u8; out_len];
    // One vertically resized row: colour in slots 0..3, alpha (when the source has one) in 3.
    let mut band = vec![0f32; (w as usize).checked_mul(4)?];
    let mut weights_y: Vec<f32> = Vec::new();
    let mut weights_x: Vec<f32> = Vec::new();
    for oy in 0..new_h {
        let top = triangle_window(oy, h, new_h, &mut weights_y);
        band.fill(0.0);
        for (i, &wy) in weights_y.iter().enumerate() {
            let start = (top as usize + i) * w as usize * channels;
            for (x, p) in raw[start..start + w as usize * channels]
                .chunks_exact(channels)
                .enumerate()
            {
                let at = x * 4;
                match channels {
                    1 => band[at] += p[0] as f32 * wy,
                    2 => {
                        band[at] += p[0] as f32 * wy;
                        band[at + 3] += p[1] as f32 * wy;
                    }
                    3 => {
                        band[at] += p[0] as f32 * wy;
                        band[at + 1] += p[1] as f32 * wy;
                        band[at + 2] += p[2] as f32 * wy;
                    }
                    _ => {
                        band[at] += p[0] as f32 * wy;
                        band[at + 1] += p[1] as f32 * wy;
                        band[at + 2] += p[2] as f32 * wy;
                        band[at + 3] += p[3] as f32 * wy;
                    }
                }
            }
        }
        for ox in 0..new_w {
            let left = triangle_window(ox, w, new_w, &mut weights_x);
            let mut t = [0f32; 4];
            for (i, &wx) in weights_x.iter().enumerate() {
                let at = (left as usize + i) * 4;
                t[0] += band[at] * wx;
                t[1] += band[at + 1] * wx;
                t[2] += band[at + 2] * wx;
                t[3] += band[at + 3] * wx;
            }
            let at = (oy as usize * new_w as usize + ox as usize) * 4;
            let r = round8(t[0]);
            out[at] = r;
            if channels <= 2 {
                // `image` resizes luma (its first channel) and `into_rgba8` replicates it.
                out[at + 1] = r;
                out[at + 2] = r;
            } else {
                out[at + 1] = round8(t[1]);
                out[at + 2] = round8(t[2]);
            }
            out[at + 3] = if alpha { round8(t[3]) } else { 255 };
        }
    }
    image::RgbaImage::from_raw(new_w, new_h, out)
}

/// The clamped source window and normalized triangle weights for output pixel `at` when `src`
/// pixels become `dst`, exactly as `imageops::resize` (support 1) computes them.
fn triangle_window(at: u32, src: u32, dst: u32, weights: &mut Vec<f32>) -> u32 {
    let ratio = src as f32 / dst as f32;
    let sratio = if ratio < 1.0 { 1.0 } else { ratio };
    let input = (at as f32 + 0.5) * ratio;
    let left = ((input - sratio).floor() as i64).clamp(0, i64::from(src) - 1);
    let right = ((input + sratio).ceil() as i64).clamp(left + 1, i64::from(src));
    let centre = input - 0.5;
    weights.clear();
    let mut sum = 0.0f32;
    for i in left..right {
        let d = (i as f32 - centre) / sratio;
        let w = if d.abs() < 1.0 { 1.0 - d.abs() } else { 0.0 };
        weights.push(w);
        sum += w;
    }
    for w in weights.iter_mut() {
        *w /= sum;
    }
    left as u32
}

/// `image`'s output conversion for a resized `u8` channel: clamp, then round to nearest.
fn round8(v: f32) -> u8 {
    v.clamp(0.0, 255.0).round() as u8
}

/// Box-filters rows of a `w` × `h` picture down to [`fitted`]'s size as they arrive: each
/// output pixel is the mean of the source pixels that land on it. Holds one output row of sums.
struct Shrink {
    w: u32,
    h: u32,
    out: image::RgbaImage,
    /// How many source columns land on each output column. (Which output column a source
    /// column lands on is `x * out_w / w` floored; its segment ends are worked out as the row
    /// is read, not tabulated for every source column.)
    across: Vec<u64>,
    sums: Vec<u64>,
    /// The output row being summed, and how many source rows it has had.
    band: u32,
    rows: u64,
    y: u32,
}

impl Shrink {
    fn new(w: u32, h: u32, max: u32) -> Shrink {
        let (ow, oh) = fitted(w, h, max);
        // Source columns `ceil(c * w / ow) .. ceil((c + 1) * w / ow)` land on output column
        // `c` (the columns whose `x * ow / w` floors to `c`).
        let across: Vec<u64> = (0..ow as u64)
            .map(|c| ((c + 1) * w as u64).div_ceil(ow as u64) - (c * w as u64).div_ceil(ow as u64))
            .collect();
        Shrink {
            w,
            h,
            out: image::RgbaImage::new(ow, oh),
            across,
            sums: vec![0; ow as usize * 4],
            band: 0,
            rows: 0,
            y: 0,
        }
    }

    fn row(&mut self, data: &[u8], channels: usize) {
        if self.y >= self.h {
            return;
        }
        let band = (self.y as u64 * self.out.height() as u64 / self.h as u64) as u32;
        if band != self.band {
            self.flush();
            self.band = band;
        }
        // Walk the row segment by segment: the source columns landing on each output column
        // are a run, ending where `x * ow / w` reaches the next output column.
        let pixels = data.chunks_exact(channels).take(self.w as usize);
        let ow = self.out.width() as u64;
        let (mut x, mut column) = (0usize, 0u64);
        let mut rest = pixels;
        while x < self.w as usize && column < ow {
            let end = (((column + 1) * self.w as u64).div_ceil(ow) as usize).min(self.w as usize);
            if end <= x {
                column += 1;
                continue;
            }
            let at = column as usize * 4;
            for p in rest.by_ref().take(end - x) {
                let rgba = match channels {
                    1 => [p[0], p[0], p[0], 255],
                    2 => [p[0], p[0], p[0], p[1]],
                    3 => [p[0], p[1], p[2], 255],
                    _ => [p[0], p[1], p[2], p[3]],
                };
                for (sum, c) in self.sums[at..at + 4].iter_mut().zip(rgba) {
                    *sum += c as u64;
                }
            }
            x = end;
            column += 1;
        }
        self.rows += 1;
        self.y += 1;
    }

    fn flush(&mut self) {
        if self.rows == 0 {
            return;
        }
        for (x, n) in self.across.iter().enumerate() {
            let n = n * self.rows;
            let sums = &mut self.sums[x * 4..x * 4 + 4];
            let mean = |s: u64| ((s + n / 2) / n.max(1)) as u8;
            let pixel = image::Rgba([mean(sums[0]), mean(sums[1]), mean(sums[2]), mean(sums[3])]);
            self.out.put_pixel(x as u32, self.band, pixel);
            sums.fill(0);
        }
        self.rows = 0;
    }

    fn finish(mut self) -> image::RgbaImage {
        self.flush();
        self.out
    }
}

/// Made pictures kept under a byte budget. Past it, the least recently drawn go first, except
/// those drawn within `grace`: they are on screen, and making them again on every frame would
/// cost more than going over. What goes is handed back so the caller can free it where it is
/// drawn too (GPUI's sprite atlas).
pub struct Lru<K, V> {
    budget: u64,
    grace: Duration,
    used: u64,
    entries: HashMap<K, Entry<V>>,
}

struct Entry<V> {
    value: V,
    bytes: u64,
    drawn: Instant,
}

impl<K: Eq + Hash + Clone, V> Lru<K, V> {
    pub fn new(budget: u64, grace: Duration) -> Self {
        Lru {
            budget,
            grace,
            used: 0,
            entries: HashMap::new(),
        }
    }

    /// The value for `key`, marked as drawn at `now`.
    pub fn get(&mut self, key: &K, now: Instant) -> Option<&V> {
        let entry = self.entries.get_mut(key)?;
        entry.drawn = now;
        Some(&entry.value)
    }

    /// The value for `key` without marking it drawn.
    pub fn peek(&self, key: &K) -> Option<&V> {
        self.entries.get(key).map(|e| &e.value)
    }

    /// Keeps `value` (`bytes` big) for `key`, drawn at `now`; returns what had to go.
    pub fn insert(&mut self, key: K, value: V, bytes: u64, now: Instant) -> Vec<V> {
        let mut gone = Vec::new();
        if let Some(old) = self.entries.insert(
            key,
            Entry {
                value,
                bytes,
                drawn: now,
            },
        ) {
            self.used -= old.bytes;
            gone.push(old.value);
        }
        self.used += bytes;
        gone.extend(self.trim(now));
        gone
    }

    /// Drops the least recently drawn values until the budget holds again (or only values
    /// drawn within `grace` are left); returns them.
    pub fn trim(&mut self, now: Instant) -> Vec<V> {
        let mut gone = Vec::new();
        while self.used > self.budget {
            let oldest = self
                .entries
                .iter()
                .filter(|(_, e)| now.saturating_duration_since(e.drawn) >= self.grace)
                .min_by_key(|(_, e)| e.drawn)
                .map(|(k, _)| k.clone());
            let Some(entry) = oldest.and_then(|k| self.entries.remove(&k)) else {
                break;
            };
            self.used -= entry.bytes;
            gone.push(entry.value);
        }
        gone
    }

    /// The bytes kept.
    pub fn used(&self) -> u64 {
        self.used
    }

    pub fn over_budget(&self) -> bool {
        self.used > self.budget
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "horizon-launcher-pictures-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn fits_inside_the_box_keeping_the_shape() {
        assert_eq!(fitted(32768, 16384, 640), (640, 320));
        assert_eq!(fitted(1080, 1920, 640), (360, 640));
        assert_eq!(fitted(1920, 1080, 3840), (1920, 1080));
        assert_eq!(fitted(100_000, 1, 640), (640, 1));
        assert_eq!(fitted(0, 0, 640), (1, 1));
    }

    #[test]
    fn pictures_are_made_at_their_drawn_size_but_never_above_the_gpu_limit() {
        // An 8K screen keeps every pixel it can show.
        assert_eq!(drawn_side(3840., 2., 16384), 7680);
        assert_eq!(drawn_side(335., 2., 16384), 768);
        // A resize by a few points makes the same size.
        assert_eq!(drawn_side(1440., 1., 16384), drawn_side(1430., 1., 16384));
        // However big the window, never above the GPU's limit.
        for limit in [2048, 8192, 16384, 32768] {
            for points in [1., 900., 7680., 1e6, f32::MAX] {
                for scale in [1., 1.5, 3.] {
                    let side = drawn_side(points, scale, limit);
                    assert!((1..=limit).contains(&side), "{points} × {scale}: {side}");
                }
            }
        }
    }

    #[test]
    fn a_picture_wider_than_the_gpu_limit_comes_out_within_it() {
        // 20000 px wide (over the 16384 atlas): what reaches GPUI fits in its atlas.
        let dir = scratch("over-limit");
        let path = dir.join("wide.png");
        image::RgbImage::from_pixel(20000, 40, image::Rgb([10, 200, 30]))
            .save(&path)
            .unwrap();
        let side = drawn_side(1e6, 2., ATLAS_MAX);
        let out = load_fitted(&path, side).unwrap();
        assert!(out.width() <= ATLAS_MAX && out.height() <= ATLAS_MAX);
        assert_eq!(out.dimensions(), (ATLAS_MAX, 33));
        assert_eq!(out.get_pixel(100, 10).0, [10, 200, 30, 255]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_big_png_comes_out_small_with_its_colours_averaged() {
        // 64 × 32 in vertical stripes, 2 px red, 2 px blue: down to 16 × 8, each output pixel
        // covers 4 × 4 source pixels, half of each colour.
        let dir = scratch("stripes");
        let path = dir.join("big.png");
        image::RgbaImage::from_fn(64, 32, |x, _| match (x / 2) % 2 {
            0 => image::Rgba([255, 0, 0, 255]),
            _ => image::Rgba([0, 0, 255, 255]),
        })
        .save(&path)
        .unwrap();
        let small = load_fitted(&path, 16).unwrap();
        assert_eq!(small.dimensions(), (16, 8));
        for p in small.pixels() {
            assert_eq!(p.0, [128, 0, 128, 255]);
        }
        // A picture already small enough keeps every pixel.
        let same = load_fitted(&path, 64).unwrap();
        assert_eq!(same.get_pixel(1, 0).0, [255, 0, 0, 255]);
        assert_eq!(same.get_pixel(2, 31).0, [0, 0, 255, 255]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn grey_rgb_and_jpeg_pictures_are_read_too() {
        let dir = scratch("formats");
        let grey = dir.join("grey.png");
        image::GrayImage::from_pixel(40, 20, image::Luma([90]))
            .save(&grey)
            .unwrap();
        let out = load_fitted(&grey, 10).unwrap();
        assert_eq!(out.dimensions(), (10, 5));
        assert_eq!(out.get_pixel(3, 3).0, [90, 90, 90, 255]);
        // Named .png but a JPEG inside: read by what it is.
        let jpeg = dir.join("shot.png");
        image::RgbImage::from_pixel(40, 20, image::Rgb([200, 40, 40]))
            .save_with_format(&jpeg, image::ImageFormat::Jpeg)
            .unwrap();
        let out = load_fitted(&jpeg, 10).unwrap();
        assert_eq!(out.dimensions(), (10, 5));
        let [r, g, b, a] = out.get_pixel(5, 2).0;
        assert!(r > 180 && g < 70 && b < 70 && a == 255, "{r} {g} {b} {a}");
        assert!(load_fitted(&dir.join("missing.png"), 10).is_err());
        std::fs::write(dir.join("broken.png"), b"\x89PNG\r\n\x1a\nnope").unwrap();
        assert!(load_fitted(&dir.join("broken.png"), 10).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_cache_stays_under_its_budget_dropping_the_oldest_first() {
        let t0 = Instant::now();
        let s = Duration::from_secs(1);
        let mut lru = Lru::new(100, Duration::from_secs(2));
        assert!(lru.insert("a", 'a', 40, t0).is_empty());
        assert!(lru.insert("b", 'b', 40, t0 + s).is_empty());
        // `a` drawn again: `b` is now the least recently drawn.
        assert_eq!(lru.get(&"a", t0 + 3 * s), Some(&'a'));
        assert_eq!(lru.insert("c", 'c', 40, t0 + 6 * s), vec!['b']);
        assert_eq!(lru.used(), 80);
        assert_eq!(lru.peek(&"b"), None);
        // Replacing a key hands back the old value and counts only the new one.
        assert_eq!(lru.insert("c", 'C', 10, t0 + 6 * s), vec!['c']);
        assert_eq!(lru.used(), 50);
    }

    #[test]
    fn pictures_on_screen_stay_even_over_budget_until_they_leave_it() {
        let t0 = Instant::now();
        let mut lru = Lru::new(100, Duration::from_secs(2));
        for i in 0..5u32 {
            assert!(lru.insert(i, i, 40, t0).is_empty());
        }
        // All five drawn within the grace: over budget, but nothing goes.
        assert_eq!(lru.used(), 200);
        assert!(lru.over_budget());
        // Later only 0 and 1 are still drawn: the rest go, oldest first, back under budget.
        let later = t0 + Duration::from_secs(5);
        lru.get(&0, later);
        lru.get(&1, later);
        let mut gone = lru.trim(later);
        gone.sort();
        assert_eq!(gone, vec![2, 3, 4]);
        assert_eq!(lru.used(), 80);
        assert_eq!(lru.len(), 2);
    }

    #[test]
    #[ignore = "slow soak: 2 GiB of pixels; run with --ignored --nocapture"]
    fn a_32k_screenshot_is_read_in_little_memory() {
        // The size of the pictures in the 24 GiB report: decoded whole, 2 GiB each.
        let dir = scratch("huge");
        let path = dir.join("huge.png");
        let (w, h) = (32768u32, 16384u32);
        {
            let file = std::io::BufWriter::new(File::create(&path).unwrap());
            let mut encoder = png::Encoder::new(file, w, h);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_compression(png::Compression::Fastest);
            let mut writer = encoder
                .write_header()
                .unwrap()
                .into_stream_writer()
                .unwrap();
            let row: Vec<u8> = (0..w * 4).map(|i| (i % 251) as u8).collect();
            for _ in 0..h {
                std::io::Write::write_all(&mut writer, &row).unwrap();
            }
            writer.finish().unwrap();
        }
        let rss = || {
            std::fs::read_to_string("/proc/self/status")
                .ok()
                .and_then(|s| {
                    s.lines()
                        .find(|l| l.starts_with("VmHWM:"))
                        .and_then(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok())
                })
        };
        let before = rss();
        let start = Instant::now();
        let small = load_fitted(&path, 640).unwrap();
        assert_eq!(small.dimensions(), (640, 320));
        eprintln!(
            "decoded in {:?}, peak RSS {before:?} → {:?} KiB",
            start.elapsed(),
            rss()
        );
        if let (Some(a), Some(b)) = (before, rss()) {
            assert!(b - a < 64 << 10, "peak RSS grew {} KiB", b - a);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
