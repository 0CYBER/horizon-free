use super::*;

pub fn decode(path: &Path) -> Result<(u32, u32, Vec<u8>)> {
    decode_bytes(&horizon_core::prepared_files::read(path)?)
}
/// The image formats [`decode_image_bytes`] reads, told apart by their own
/// leading bytes rather than by a file name: what a server sends has no name,
/// and a name would not be trustworthy anyway.
///
/// The game's own resources are PNG throughout, and so are a resource pack's
/// (vanilla's `NativeImage.read` takes PNG only), so [`decode_bytes`] stays
/// PNG-only. WebP and JPEG are for images fetched from the network (Modrinth
/// project icons in the resource pack browser), which are commonly either.
pub(super) enum ImageFormat {
    Png,
    /// `RIFF....WEBP`.
    WebP,
    /// Starts with the SOI marker `FF D8`.
    Jpeg,
}

impl ImageFormat {
    /// The format `data` begins with, or `None` for anything else.
    pub(super) fn sniff(data: &[u8]) -> Option<Self> {
        const PNG_MAGIC: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        if data.starts_with(&PNG_MAGIC) {
            return Some(Self::Png);
        }
        if data.len() >= 12 && data.starts_with(b"RIFF") && &data[8..12] == b"WEBP" {
            return Some(Self::WebP);
        }
        if data.starts_with(&[0xFF, 0xD8]) {
            return Some(Self::Jpeg);
        }
        None
    }
}

/// The most pixels a fetched image may claim: its header alone sizes the
/// buffer, and a hostile one could ask for gigabytes. 4096 x 4096 RGBA is 64 MiB.
pub(super) const MAX_FETCHED_PIXELS: u64 = 4096 * 4096;

pub(super) fn check_fetched_size(width: u64, height: u64) -> Result<()> {
    if width * height > MAX_FETCHED_PIXELS {
        return Err(format!("a {width}x{height} image is too large to decode").into());
    }
    Ok(())
}

/// A WebP image as RGBA8. Still frames and animations both decode; an
/// animation gives its first frame, as an animated PNG would.
fn decode_webp(data: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    let mut decoder =
        image_webp::WebPDecoder::new(std::io::Cursor::new(data)).map_err(|e| e.to_string())?;
    let (width, height) = decoder.dimensions();
    check_fetched_size(u64::from(width), u64::from(height))?;
    // Four bytes a pixel whether or not the image carries alpha: the caller
    // always wants RGBA.
    let mut rgba = vec![0u8; (width as usize) * (height as usize) * 4];
    if decoder.has_alpha() {
        decoder.read_image(&mut rgba).map_err(|e| e.to_string())?;
    } else {
        let mut rgb = vec![0u8; (width as usize) * (height as usize) * 3];
        decoder.read_image(&mut rgb).map_err(|e| e.to_string())?;
        for (out, pixel) in rgba
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(rgb.as_chunks::<3>().0)
        {
            out.copy_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
        }
    }
    Ok((width, height, rgba))
}

/// A JPEG image as RGBA8. JPEG has no alpha, so every pixel is opaque.
fn decode_jpeg(data: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    let mut decoder = zune_jpeg::JpegDecoder::new(data);
    // The size comes from the headers, before any pixel buffer is made.
    decoder.decode_headers().map_err(|e| e.to_string())?;
    let info = decoder.info().ok_or("the JPEG states no size")?;
    let (width, height) = (u32::from(info.width), u32::from(info.height));
    check_fetched_size(u64::from(width), u64::from(height))?;
    let pixels = decoder.decode().map_err(|e| e.to_string())?;
    let count = (width as usize) * (height as usize);
    // The decoder gives RGB for a colour image and one byte a pixel for a
    // greyscale one; both become RGBA here.
    let channels = pixels.len().checked_div(count).unwrap_or(0);
    let mut rgba = Vec::with_capacity(count * 4);
    match channels {
        3 => {
            for p in pixels.as_chunks::<3>().0 {
                rgba.extend_from_slice(&[p[0], p[1], p[2], 255]);
            }
        }
        1 => {
            for p in &pixels {
                rgba.extend_from_slice(&[*p, *p, *p, 255]);
            }
        }
        _ => return Err("the JPEG decoded to an unexpected channel count".into()),
    }
    Ok((width, height, rgba))
}

/// An image fetched from the network (PNG, WebP or JPEG) as RGBA pixels. WebP
/// and JPEG go to their own decoders; anything else goes to the PNG reader, so
/// its error is the one reported.
pub fn decode_image_bytes(data: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    match ImageFormat::sniff(data) {
        Some(ImageFormat::WebP) => decode_webp(data),
        Some(ImageFormat::Jpeg) => decode_jpeg(data),
        // A PNG's IHDR states the size before the decoder sizes its pixel
        // buffer, so it is checked there like the WebP and JPEG headers: the
        // PNG reader alone would trust the header and allocate it.
        Some(ImageFormat::Png) | None => {
            if let Some((width, height)) = png_bytes_size(data) {
                check_fetched_size(u64::from(width), u64::from(height))?;
            }
            decode_bytes(data)
        }
    }
}

/// A PNG in memory as RGBA pixels.
pub fn decode_bytes(data: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    let (mut reader, mut bytes) = read_png(data)?;
    let info = reader.next_frame(&mut bytes)?;
    let channels = info.color_type.samples();
    let mut rgba = Vec::with_capacity(info.width as usize * info.height as usize * 4);
    for p in bytes[..info.buffer_size()].chunks_exact(channels) {
        rgba.extend(match channels {
            4 => [p[0], p[1], p[2], p[3]],
            3 => [p[0], p[1], p[2], 255],
            2 => [p[0], p[0], p[0], p[1]],
            _ => [p[0], p[0], p[0], 255],
        });
    }
    Ok((info.width, info.height, rgba))
}

/// A PNG's width and height from its first 24 bytes (`IHDR`), before any
/// pixel buffer is made.
pub fn png_bytes_size(data: &[u8]) -> Option<(u32, u32)> {
    let header = data.get(..24)?;
    if header[..8] != *b"\x89PNG\r\n\x1a\n" || header[12..16] != *b"IHDR" {
        return None;
    }
    let field = |at: usize| u32::from_be_bytes(header[at..at + 4].try_into().unwrap_or_default());
    Some((field(16), field(20)))
}
/// A pack PNG's reader, set to give 8-bit samples, and the zeroed buffer its `next_frame` fills;
/// an error when the header claims more pixels than any texture it could fill. The PNG reader
/// trusts the header and leaves this buffer to its caller, so a pack file of a few dozen bytes
/// could otherwise ask for gigabytes and end the game. The header is checked before `read_info`,
/// whose own row-size arithmetic trusts it too. Only the pixel count is bounded, by a full
/// [`MAX_ATLAS_SIZE`] atlas (1 GiB of RGBA): a sheet may be far longer than any texture side
/// (an animation strip of small frames), so sides are checked on what is cut from it.
pub(crate) fn read_png<B: AsRef<[u8]>>(
    bytes: B,
) -> std::result::Result<(png::Reader<std::io::Cursor<B>>, Vec<u8>), String> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    // As stb_image, which never checks chunk CRCs: packs ship PNGs with wrong ones.
    decoder.ignore_checksums(true);
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let (width, height) = decoder
        .read_header_info()
        .map_err(|e| e.to_string())?
        .size();
    check_png_size(width, height)?;
    let reader = decoder.read_info().map_err(|e| e.to_string())?;
    let size = reader
        .output_buffer_size()
        .ok_or_else(|| format!("a {width}x{height} PNG exceeds the decoder's limits"))?;
    Ok((reader, vec![0; size]))
}
pub(super) fn check_png_size(width: u32, height: u32) -> std::result::Result<(), String> {
    let atlas = u64::from(MAX_ATLAS_SIZE);
    if u64::from(width) * u64::from(height) > atlas * atlas {
        return Err(format!(
            "a {width}x{height} PNG is larger than any texture it could fill"
        ));
    }
    Ok(())
}
/// A PNG whose header claims `width` x `height` RGBA pixels and whose image data is empty: a
/// few dozen bytes that ask a decoder to reserve memory for every claimed pixel.
#[cfg(test)]
pub(crate) fn claimed_size_png(width: u32, height: u32) -> Vec<u8> {
    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = !0u32;
        for &byte in bytes {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8; 4], data: &[u8]| {
        png.extend_from_slice(&u32::try_from(data.len()).unwrap().to_be_bytes());
        let start = png.len();
        png.extend_from_slice(kind);
        png.extend_from_slice(data);
        let crc = crc32(&png[start..]);
        png.extend_from_slice(&crc.to_be_bytes());
    };
    let mut ihdr = [0; 13];
    ihdr[..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    // 8 bits a channel, RGBA, no interlace.
    ihdr[8] = 8;
    ihdr[9] = 6;
    chunk(b"IHDR", &ihdr);
    // An empty zlib stream.
    chunk(b"IDAT", &[0x78, 0x9C, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01]);
    chunk(b"IEND", &[]);
    png
}
/// A real `width` x `height` RGBA PNG, every pixel opaque grey.
#[cfg(test)]
pub(crate) fn grey_png(width: u32, height: u32) -> Vec<u8> {
    let mut encoded = Vec::new();
    let mut encoder = png::Encoder::new(&mut encoded, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    let pixels = [128, 128, 128, 255].repeat(width as usize * height as usize);
    writer.write_image_data(&pixels).unwrap();
    writer.finish().unwrap();
    encoded
}
/// A PNG's width and height, from its header alone.
pub(super) fn png_size(source: &ResourceSource, path: &str) -> Option<(u32, u32)> {
    png_bytes_size(&source.read_head(path, 24).ok()?)
}

pub(super) fn decode_resource(source: &ResourceSource, name: &str) -> Result<(u32, u32, Vec<u8>)> {
    decode_cache::decode_cached(&source.read(name)?)
}

/// `w`x`h` RGBA texels filtered down to `tw`x`th`, each target texel the average of the
/// source texels whose centres it covers (a 32 texel texture halved averages 2x2 blocks).
/// Alpha is averaged premultiplied, so a transparent texel does not darken the art's edge.
pub(crate) fn resample_rgba(pixels: &[u8], w: u32, h: u32, tw: u32, th: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity((tw * th * 4) as usize);
    let at = |x: u32, y: u32| {
        let i = ((y.min(h - 1) * w + x.min(w - 1)) * 4) as usize;
        [
            f32::from(pixels[i]),
            f32::from(pixels[i + 1]),
            f32::from(pixels[i + 2]),
            f32::from(pixels[i + 3]),
        ]
    };
    for ty in 0..th {
        let y0 = ty as f32 * h as f32 / th as f32;
        let y1 = (ty + 1) as f32 * h as f32 / th as f32;
        let rows = ((y0.floor() as u32)..(y1.ceil() as u32)).filter(|&y| {
            let centre = y as f32 + 0.5;
            centre >= y0 && centre < y1
        });
        let rows: Vec<u32> = rows.collect();
        for tx in 0..tw {
            let x0 = tx as f32 * w as f32 / tw as f32;
            let x1 = (tx + 1) as f32 * w as f32 / tw as f32;
            let (mut sum, mut alpha, mut count) = ([0.0f32; 3], 0.0f32, 0.0f32);
            for &y in &rows {
                for x in (x0.floor() as u32)..(x1.ceil() as u32) {
                    let centre = x as f32 + 0.5;
                    if centre < x0 || centre >= x1 {
                        continue;
                    }
                    let [r, g, b, a] = at(x, y);
                    let a = a / 255.0;
                    sum[0] += r * a;
                    sum[1] += g * a;
                    sum[2] += b * a;
                    alpha += a;
                    count += 1.0;
                }
            }
            let texel = if alpha > 0.0 {
                [
                    (sum[0] / alpha).round() as u8,
                    (sum[1] / alpha).round() as u8,
                    (sum[2] / alpha).round() as u8,
                    (alpha / count.max(1.0) * 255.0).round() as u8,
                ]
            } else {
                [0, 0, 0, 0]
            };
            out.extend_from_slice(&texel);
        }
    }
    out
}
