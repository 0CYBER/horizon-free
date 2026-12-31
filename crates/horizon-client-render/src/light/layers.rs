use super::*;

/// Exact variant-and-payload equality between two already-compact `Light` values.
#[inline]
pub(super) fn light_exact_eq(a: &Light, b: &Light) -> bool {
    match (a, b) {
        (Light::Uniform(x), Light::Uniform(y)) => x == y,
        (Light::Sky(a, x), Light::Sky(b, y)) | (Light::Block(a, x), Light::Block(b, y)) => {
            x == y && a == b
        }
        (Light::Full(a), Light::Full(b)) => a == b,
        _ => false,
    }
}

/// A column's light as vanilla stores it, two DataLayers per section (sky,
/// block; `layers[i]` for section `i`, `None` where no layer is stored), into
/// the sections' packed light, which then needs no light job. A missing sky
/// layer repeats the bottom layer of the nearest stored one above it, and
/// `above` (per `z << 4 | x`) above the highest
/// (`SkyLightSectionStorage.getLightValue`); a missing block layer is dark.
pub fn light_from_layers<L: AsRef<[u8]>>(
    chunk: &mut Chunk,
    layers: &[(Option<L>, Option<L>)],
    mut above: [u8; 256],
    sky_light: bool,
) {
    let sections = chunk.sections.len();
    for (si, (sky, block)) in layers.iter().enumerate().take(sections).rev() {
        let sky = sky.as_ref().filter(|_| sky_light);
        if sky.is_none() && block.is_none() && above.iter().all(|&v| v == above[0]) {
            let target = above[0] << 4;
            let current = &chunk.sections[si];
            if matches!(current.light, Light::Uniform(v) if v == target)
                && !section_needs_compact(current)
            {
                continue;
            }
            let section = Arc::make_mut(&mut chunk.sections[si]);
            section.light = Light::Uniform(target);
            section.compact();
            continue;
        }
        if let Some(sky) = sky
            && block.is_none()
            && sky.as_ref().len() == 2048
        {
            let slice = sky.as_ref();
            for (i, a) in above.iter_mut().enumerate() {
                *a = nibble(slice, i);
            }
            let first = slice[0];
            if first & 15 == first >> 4 && slice.iter().all(|&b| b == first) {
                let target = (first & 15) << 4;
                let current = &chunk.sections[si];
                if matches!(current.light, Light::Uniform(v) if v == target)
                    && !section_needs_compact(current)
                {
                    continue;
                }
                let section = Arc::make_mut(&mut chunk.sections[si]);
                section.light = Light::Uniform(target);
                section.compact();
            } else {
                let layer: &[u8; 2048] = slice.try_into().expect("checked 2048 bytes");
                let current = &chunk.sections[si];
                if matches!(&current.light, Light::Sky(rows, 0) if {
                    let mut buf = [0u8; 2048];
                    rows.write_layer(&mut buf);
                    &buf[..] == slice
                }) && !section_needs_compact(current)
                {
                    continue;
                }
                let section = Arc::make_mut(&mut chunk.sections[si]);
                section.light = Light::Sky(crate::chunk::NibbleRows::from_layer(layer), 0);
                section.compact();
            }
            continue;
        }
        let mut data = [0u8; 4096];
        let sky_arr: Option<&[u8; 2048]> = sky.and_then(|s| s.as_ref().try_into().ok());
        let blk_arr: Option<&[u8; 2048]> = block.as_ref().and_then(|b| b.as_ref().try_into().ok());
        match (sky_arr, blk_arr) {
            (Some(s), Some(b)) => {
                horizon_simd::nibble::merge_nibble_layers(s, b, &mut data);
            }
            (None, Some(b)) if sky.is_none() => {
                let mut sky_layer = [0u8; 2048];
                let mut plane = [0u8; 128];
                for (dst, pair) in plane.iter_mut().zip(above.as_chunks::<2>().0) {
                    *dst = (pair[0] & 15) | ((pair[1] & 15) << 4);
                }
                for chunk in sky_layer.as_chunks_mut::<128>().0 {
                    *chunk = plane;
                }
                horizon_simd::nibble::merge_nibble_layers(&sky_layer, b, &mut data);
            }
            (None, None) if sky.is_none() && block.is_none() => {
                let mut plane = [0u8; 256];
                for (dst, &a) in plane.iter_mut().zip(&above) {
                    *dst = a << 4;
                }
                for chunk in data.as_chunks_mut::<256>().0 {
                    *chunk = plane;
                }
            }
            _ => {
                for (i, packed) in data.iter_mut().enumerate() {
                    let s = sky.map_or(above[i & 255], |a| nibble(a.as_ref(), i));
                    let b = block.as_ref().map_or(0, |a| nibble(a.as_ref(), i));
                    *packed = s << 4 | b;
                }
            }
        }
        for (a, &d) in above.iter_mut().zip(&data[..256]) {
            *a = d >> 4;
        }
        let new_light = Light::from_slice(&data);
        let current = &chunk.sections[si];
        if light_exact_eq(&current.light, &new_light) && !section_needs_compact(current) {
            continue;
        }
        let section = Arc::make_mut(&mut chunk.sections[si]);
        section.light = new_light;
        section.compact();
    }
    crate::chunk::share_uniform(&mut chunk.sections);
    chunk.lit = true;
    chunk.light_loaded = true;
}

/// A light update's layers (`LevelLightEngine.queueSectionData`): each one
/// given replaces that kind of light in its section, the other kind stays.
/// Returns the sections whose light changed.
pub fn update_light_layers<L: AsRef<[u8]>>(
    chunk: &mut Chunk,
    layers: &[(Option<L>, Option<L>)],
    sky_light: bool,
) -> Vec<usize> {
    let mut changed = Vec::new();
    for (si, ((sky, block), section)) in layers.iter().zip(&mut chunk.sections).enumerate() {
        let sky = sky.as_ref().filter(|_| sky_light);
        let sky = changed_layer(&section.light, sky, true);
        let block = changed_layer(&section.light, block.as_ref(), false);
        if sky.is_none() && block.is_none() {
            continue;
        }
        let section = Arc::make_mut(section);
        let old = std::mem::replace(&mut section.light, Light::Uniform(0));
        section.light = replace_layers(old, sky, block);
        section.compact();
        changed.push(si);
    }
    changed
}

enum LightLayer {
    Uniform(u8),
    Rows(NibbleRows),
}

impl LightLayer {
    fn compact(self) -> Self {
        if let Self::Rows(rows) = &self
            && let Some(v) = rows.uniform()
        {
            return Self::Uniform(v);
        }
        self
    }
}

fn layer_is_uniform(layer: &[u8; 2048], value: u8) -> bool {
    let pattern = [value | (value << 4); 32];
    layer.as_chunks::<32>().0.iter().all(|row| *row == pattern)
}

fn changed_layer<L: AsRef<[u8]>>(
    light: &Light,
    layer: Option<&L>,
    sky: bool,
) -> Option<LightLayer> {
    // Padded layers historically use the first 2048 bytes. Short layers fail
    // before installing the section.
    let layer = layer?
        .as_ref()
        .first_chunk::<2048>()
        .expect("light layer is shorter than 2048 bytes");
    let rows = match (light, sky) {
        (Light::Uniform(v), true) => return changed_uniform_layer(layer, v >> 4),
        (Light::Uniform(v), false) => return changed_uniform_layer(layer, v & 15),
        (Light::Sky(_, v), false) | (Light::Block(_, v), true) => {
            return changed_uniform_layer(layer, *v);
        }
        (Light::Sky(rows, _), true) | (Light::Block(rows, _), false) => rows,
        (Light::Full(full), true) => &full.sky,
        (Light::Full(full), false) => &full.block,
    };
    if layer
        .as_chunks::<8>()
        .0
        .iter()
        .enumerate()
        .all(|(i, row)| u64::from_le_bytes(*row) == rows.row(i))
    {
        None
    } else {
        Some(packet_light_layer(layer))
    }
}

fn changed_uniform_layer(layer: &[u8; 2048], old: u8) -> Option<LightLayer> {
    let next = packet_light_layer(layer);
    (!matches!(next, LightLayer::Uniform(v) if v == old)).then_some(next)
}

fn packet_light_layer(layer: &[u8; 2048]) -> LightLayer {
    let first = layer[0] & 15;
    if layer_is_uniform(layer, first) {
        LightLayer::Uniform(first)
    } else {
        LightLayer::Rows(NibbleRows::from_layer(layer))
    }
}

fn replace_layers(old: Light, sky: Option<LightLayer>, block: Option<LightLayer>) -> Light {
    use LightLayer::{Rows, Uniform};
    let (old_sky, old_block) = match old {
        Light::Uniform(v) => (Uniform(v >> 4), Uniform(v & 15)),
        Light::Sky(rows, v) => (Rows(rows), Uniform(v)),
        Light::Block(rows, v) => (Uniform(v), Rows(rows)),
        Light::Full(full) => (Rows(full.sky), Rows(full.block)),
    };
    match (
        sky.unwrap_or_else(|| old_sky.compact()),
        block.unwrap_or_else(|| old_block.compact()),
    ) {
        (Uniform(s), Uniform(b)) => Light::Uniform(s << 4 | b),
        (Rows(s), Uniform(b)) => Light::Sky(s, b),
        (Uniform(s), Rows(b)) => Light::Block(b, s),
        (Rows(sky), Rows(block)) => Light::Full(Box::new(FullLight { sky, block })),
    }
}
