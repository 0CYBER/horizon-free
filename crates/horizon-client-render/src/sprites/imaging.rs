/// Fewer layers than any game has (vanilla's are about 1300): what a map is kept at while
/// loading assumes at least these many share the array.
const LAYERS_AT_LEAST: u64 = 1024;
/// A layer's normal map where its texture has none: flat, unoccluded, at full height.
pub const FLAT_NORMAL: [u8; 4] = [128, 128, 255, 255];
/// A layer's specular map where its texture has none: rough, not metal, not glowing.
pub const NO_SPECULAR: [u8; 4] = [0, 0, 0, 0];
/// The largest power-of-two side from `start` down (at least `SPRITE_SIZE`, at most a full
/// atlas side, whatever the budget) at which `layers` square RGBA layers take at most `bytes`.
fn side_within(start: u32, layers: u64, bytes: u64) -> u32 {
    side_within_scaled(start, layers, bytes, false)
}
/// Same as [`side_within`], but accounts for the ~33% extra memory of a full mipmap chain.
fn side_within_mipped(start: u32, layers: u64, bytes: u64) -> u32 {
    side_within_scaled(start, layers, bytes, true)
}
fn side_within_scaled(start: u32, layers: u64, bytes: u64, mipped: bool) -> u32 {
    let mut size = start
        .clamp(SPRITE_SIZE, crate::hud::MAX_ATLAS_SIZE)
        .next_power_of_two();
    let take = |size: u32| {
        let mip0 = u128::from(layers) * u128::from(size).pow(2) * 4;
        if mipped { mip0 * 4 / 3 } else { mip0 }
    };
    while size > SPRITE_SIZE && take(size) > u128::from(bytes) {
        size /= 2;
    }
    size
}
/// The most texels of a non-square frame's square [`hash_square`] walks.
const SQUARE_HASHED: u64 = 1 << 24;
/// Hashes the square of its longer side a `w` x `h` RGBA frame becomes, row by row, without
/// making it: still textures share a layer when their squares are equal, as when frames were
/// squared at decoding. A square frame is its own square. A non-square frame whose square has
/// more than [`SQUARE_HASHED`] texels hashes its own texels and shape instead: walking its square
/// would cost more than the frame, and a different shape gives the same square only for
/// degenerate content (a uniform colour, rows repeating as squaring repeats them).
fn hash_square(frame: &[u8], [w, h]: [u32; 2], hasher: &mut impl std::hash::Hasher) {
    let side = u64::from(w.max(h));
    if w != h && side * side > SQUARE_HASHED {
        hasher.write_u8(1);
        hasher.write(frame);
        hasher.write_u32(w);
        hasher.write_u32(h);
        return;
    }
    hasher.write_u8(0);
    hasher.write_u64(side);
    if w == h {
        let row_bytes = w as usize * 4;
        for r in 0..w as usize {
            hasher.write(&frame[r * row_bytes..(r + 1) * row_bytes]);
        }
        return;
    }
    let mut row = Vec::with_capacity(side as usize * 4);
    for r in 0..side {
        let source_row = (r * u64::from(h) / side) as usize * w as usize;
        row.clear();
        for c in 0..side {
            let at = (source_row + (c * u64::from(w) / side) as usize) * 4;
            row.extend_from_slice(&frame[at..at + 4]);
        }
        hasher.write(&row);
    }
}
/// Stream the `size` x `size` layer of the `w` x `h` region at `x, y` of RGBA `pixels` (`stride`
/// pixels wide) directly into `out`.
fn region_layer_into(
    pixels: &[u8],
    stride: u32,
    [x, y, w, h]: [u32; 4],
    size: u32,
    out: &mut Vec<u8>,
) {
    if size == 0 || w == 0 || h == 0 {
        return;
    }
    if w == h {
        if x == 0 && y == 0 && stride == w {
            let frame_bytes = w as usize * h as usize * 4;
            resample_into(&pixels[..frame_bytes], w, size, out);
            return;
        }
        if w == size {
            let row_bytes = w as usize * 4;
            let stride_bytes = stride as usize * 4;
            let x_bytes = x as usize * 4;
            for row in 0..h as usize {
                let start = (y as usize + row) * stride_bytes + x_bytes;
                out.extend_from_slice(&pixels[start..start + row_bytes]);
            }
            return;
        }
    }
    let side = u64::from(w.max(h));
    let pick = |i: u32, extent: u32| {
        (u64::from(i) * side / u64::from(size) * u64::from(extent) / side) as usize
    };
    let col_map: smallvec::SmallVec<[usize; 64]> = (0..size)
        .map(|column| x as usize + pick(column, w))
        .collect();
    let stride_usize = stride as usize;
    for row in 0..size {
        let row_base = (y as usize + pick(row, h)) * stride_usize;
        for &col in &col_map {
            let at = (row_base + col) * 4;
            out.extend_from_slice(&pixels[at..at + 4]);
        }
    }
}
/// The `size` x `size` layer of the `w` x `h` region at `x, y` of RGBA `pixels`, `stride` pixels
/// wide. Its texels are those of the region nearest-resampled to a square of its longer side and
/// that square nearest-resampled to `size` (`resample`), picked in one pass, so the square of
/// the longer side is never made.
fn region_layer(pixels: &[u8], stride: u32, [x, y, w, h]: [u32; 4], size: u32) -> Vec<u8> {
    if w == h && w == size && x == 0 && y == 0 && stride == w {
        return pixels[..w as usize * h as usize * 4].to_vec();
    }
    let mut out = Vec::with_capacity(size as usize * size as usize * 4);
    region_layer_into(pixels, stride, [x, y, w, h], size, &mut out);
    out
}
/// Reduce data maps by selecting whole texels: material IDs and sentinel bytes cannot be averaged.
#[allow(dead_code)]
fn shrink_map(frame: Vec<u8>, side: u32, max: u32) -> (u32, Vec<u8>) {
    if side <= max || !side.is_power_of_two() || !max.is_power_of_two() {
        return (side, frame);
    }
    (max, resample(&frame, side, max))
}
/// Nearest-resample a square RGBA frame directly into `out`.
fn resample_into(frame: &[u8], from: u32, to: u32, out: &mut Vec<u8>) {
    if from == to {
        out.extend_from_slice(frame);
        return;
    }
    if from == 0 || to == 0 {
        return;
    }
    let from_usize = from as usize;
    let to_usize = to as usize;
    if to > from && to.is_multiple_of(from) {
        let scale = to_usize / from_usize;
        let row_bytes = to_usize * 4;
        for src_row in 0..from_usize {
            let row_start = out.len();
            let base = src_row * from_usize * 4;
            for src_col in 0..from_usize {
                let px = &frame[base + src_col * 4..base + src_col * 4 + 4];
                for _ in 0..scale {
                    out.extend_from_slice(px);
                }
            }
            for _ in 1..scale {
                out.extend_from_within(row_start..row_start + row_bytes);
            }
        }
        return;
    }
    if from > to && from.is_multiple_of(to) {
        let step = from_usize / to_usize;
        for row in 0..to_usize {
            let row_base = row * step * from_usize;
            for column in 0..to_usize {
                let offset = (row_base + column * step) * 4;
                out.extend_from_slice(&frame[offset..offset + 4]);
            }
        }
        return;
    }
    let col_map: smallvec::SmallVec<[usize; 64]> = (0..to)
        .map(|column| (u64::from(column) * u64::from(from) / u64::from(to)) as usize)
        .collect();
    for row in 0..to {
        let row_base = (u64::from(row) * u64::from(from) / u64::from(to)) as usize * from_usize;
        for &src_col in &col_map {
            let offset = (row_base + src_col) * 4;
            out.extend_from_slice(&frame[offset..offset + 4]);
        }
    }
}
/// Nearest-resample a square RGBA frame to another square size.
pub(crate) fn resample(frame: &[u8], from: u32, to: u32) -> Vec<u8> {
    if from == to {
        return frame.to_vec();
    }
    let mut out = Vec::with_capacity(to as usize * to as usize * 4);
    resample_into(frame, from, to, &mut out);
    out
}

/// `(width + 1) x (height + 1)` summed-area table counting texels with alpha < 255 in any frame.
fn build_non_opaque_prefix(frames: &[Vec<u8>], width: usize, height: usize) -> Box<[u32]> {
    let stride = width + 1;
    let mut prefix = vec![0u32; (height + 1) * stride];
    for frame in frames {
        for y in 0..height {
            let row = (y + 1) * stride + 1;
            let src = y * width * 4;
            for x in 0..width {
                if frame[src + x * 4 + 3] != 255 {
                    prefix[row + x] = 1;
                }
            }
        }
    }
    for y in 1..=height {
        let row = y * stride;
        let prev = (y - 1) * stride;
        let mut row_sum = 0u32;
        for x in 1..=width {
            row_sum += prefix[row + x];
            prefix[row + x] = prefix[prev + x] + row_sum;
        }
    }
    prefix.into_boxed_slice()
}

/// Most frames one animated sprite may be cut into. Real sheets have a few hundred (the largest
/// kept in tests has 16,448); the cap bounds the per-frame allocations, not the decoded pixels.
pub(crate) const MAX_SPRITE_FRAMES: u32 = 1 << 17;

/// Refuses `count` square frames of `side` before they are made: a frame of any shape becomes a
/// square layer, so a 32768x1 image of a few hundred bytes squared at its own side would ask for
/// 4 GiB. A side may be at most [`MAX_ATLAS_SIZE`](crate::hud::MAX_ATLAS_SIZE), and all `count`
/// squares together at most a full atlas, the ceiling [`crate::hud::read_png`] puts on the image.
pub(crate) fn check_frames(side: u32, count: u32) -> std::result::Result<(), String> {
    let atlas = u128::from(crate::hud::MAX_ATLAS_SIZE);
    let texels = u128::from(count) * u128::from(side) * u128::from(side);
    if u128::from(side) > atlas || texels > atlas * atlas {
        return Err(format!(
            "{count} frames of {side}x{side} are larger than any atlas"
        ));
    }
    Ok(())
}

/// A PNG's width, height and pixels as RGBA. From the prepared data file
/// when it holds the texture: no file opened per texture, nor for its absent
/// LabPBR maps.
fn read_rgba(source: &ResourceSource, path: &str) -> Result<(u32, u32, Vec<u8>)> {
    decode_rgba(&source.read(path)?)
}
fn read_png_dimensions(source: &ResourceSource, path: &str) -> Result<(u32, u32)> {
    let bytes = source.read(path)?;
    let mut decoder = png::Decoder::new(std::io::Cursor::new(&bytes));
    decoder.ignore_checksums(true);
    let (width, height) = decoder.read_header_info()?.size();
    let atlas = u64::from(crate::hud::MAX_ATLAS_SIZE);
    if u64::from(width) * u64::from(height) > atlas * atlas {
        return Err(
            format!("a {width}x{height} PNG is larger than any texture it could fill").into(),
        );
    }
    Ok((width, height))
}
pub(crate) fn decode_rgba(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    let (reader, bytes) = crate::hud::read_png(bytes)?;
    decode_rgba_frame(reader, bytes)
}

fn decode_rgba_frame(
    mut reader: png::Reader<std::io::Cursor<&[u8]>>,
    mut bytes: Vec<u8>,
) -> Result<(u32, u32, Vec<u8>)> {
    let info = reader.next_frame(&mut bytes)?;
    if info.color_type == png::ColorType::Rgba {
        bytes.truncate(info.buffer_size());
        return Ok((info.width, info.height, bytes));
    }
    let raw = &bytes[..info.buffer_size()];
    let mut pixels = Vec::with_capacity(info.width as usize * info.height as usize * 4);
    match info.color_type {
        png::ColorType::Rgb => {
            for pixel in raw.as_chunks::<3>().0 {
                pixels.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
            }
        }
        png::ColorType::Grayscale => {
            for &g in raw {
                pixels.extend_from_slice(&[g, g, g, 255]);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for pixel in raw.as_chunks::<2>().0 {
                pixels.extend_from_slice(&[pixel[0], pixel[0], pixel[0], pixel[1]]);
            }
        }
        _ => return Err("unsupported expanded sprite format".into()),
    }
    Ok((info.width, info.height, pixels))
}

/// Companion frames use the colour image's grid; a single-frame map stays static.
fn pbr_map(
    source: &ResourceSource,
    path: &str,
    suffix: &str,
    count: u32,
    animation: Option<&AnimationMetadata>,
) -> Option<(u32, Vec<Vec<u8>>)> {
    let stem = path.strip_suffix(".png")?;
    let map = format!("{stem}{suffix}.png");
    let (map_width, map_height, pixels) = read_rgba(source, &map).ok()?;
    let (width, height) = read_png_dimensions(source, path).ok()?;
    let [frame_width, frame_height] = animation.map_or([width as i32, height as i32], |a| {
        a.frame_size(width as i32, height as i32)
    });
    let (frame_width, frame_height) = (
        u32::try_from(frame_width).ok()?,
        u32::try_from(frame_height).ok()?,
    );
    if frame_width == 0 || frame_height == 0 {
        return None;
    }
    let (columns, rows) = if count <= 1 || (map_width == frame_width && map_height == frame_height)
    {
        (1, 1)
    } else if u64::from(map_width) * u64::from(height) == u64::from(map_height) * u64::from(width) {
        (width / frame_width, height / frame_height)
    } else if u64::from(map_width) * u64::from(frame_height)
        == u64::from(map_height) * u64::from(frame_width)
    {
        (1, 1)
    } else {
        return None;
    };
    if columns == 0
        || rows == 0
        || !map_width.is_multiple_of(columns)
        || !map_height.is_multiple_of(rows)
    {
        return None;
    }
    let (w, h) = (map_width / columns, map_height / rows);
    if w == 0 || h == 0 {
        return None;
    }
    let side = w.max(h);
    let output_side = side_within(side, LAYERS_AT_LEAST, max_map_bytes()).min(side);
    let total = columns * rows;
    // Only the frames at `output_side` are made.
    check_frames(output_side, total).ok()?;
    let frames = if total == 1 && w == output_side && h == output_side {
        vec![pixels]
    } else {
        (0..total)
            .map(|index| {
                let (x, y) = (index % columns * w, index / columns * h);
                region_layer(&pixels, map_width, [x, y, w, h], output_side)
            })
            .collect()
    };
    Some((output_side, frames))
}
/// SpriteContents: the `.mcmeta` `texture` section (TextureMetadataSection's
/// mipmap strategy and alpha cutoff bias).
fn texture_section(
    metadata: Option<&BTreeMap<String, Box<serde_json::value::RawValue>>>,
) -> Option<serde_json::Value> {
    metadata
        .and_then(|v| v.get("texture"))
        .and_then(|v| serde_json::from_str(v.get()).ok())
}

/// How many reduced copies a sprite atlas keeps: the Mipmap Levels option plus the
/// resampling-only levels an upscaled pack needs, within what the atlas holds.
pub(crate) fn sprite_mipmap_limit(requested: u32, size: u32, minimum: u32, available: u32) -> u32 {
    // Only the atlas native minimum determines how many resampling-only mips to skip.
    let upscale = (size / minimum.max(1)).max(1).ilog2();
    requested.saturating_add(upscale).min(available - 1)
}
