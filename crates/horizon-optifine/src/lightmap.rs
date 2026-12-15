//! OptiFine [custom lightmaps](https://optifine.readthedocs.io/custom_lightmaps.html):
//! two columns of 16 RGB contributions, not a rescaled image of the final light texture.
//! The renderer supplies its bounded PNG decoder and the sky and torch positions of a frame.

use horizon_assets::resource_source::ResourceSource;

/// One row per light level, sky first, then torch. Values are in byte space until the two
/// contributions are added. Alpha is not a light level.
pub type Columns = [[f32; 3]; 32];

struct Palette {
    width: usize,
    rgba: Vec<u8>,
}

impl Palette {
    /// Both axes interpolate between neighbouring columns. The final sun column is for
    /// lightning; a one-column palette is constant, two columns just have night and day.
    fn columns(&self, daylight: f32, flash: bool, flicker: f32, vision: bool) -> Option<Columns> {
        let stride = self.width * 4;
        let first = if vision { 32 * stride } else { 0 };
        let rows = self.rgba.get(first..first + 32 * stride)?;
        let last = self.width - 1;
        let day = if last > 1 { last - 1 } else { last };
        let sun = if flash {
            last as f32
        } else {
            daylight.clamp(0.0, 1.0) * day as f32
        };
        let torch = (0.5 + flicker).clamp(0.0, 1.0) * last as f32;
        let mut out = [[0.0; 3]; 32];
        for (start, x) in [(0, sun), (16, torch)] {
            let left = x as usize;
            let right = (left + 1).min(last);
            let part = x - left as f32;
            for (row, rgb) in rows[start * stride..]
                .chunks_exact(stride)
                .zip(&mut out[start..start + 16])
            {
                *rgb = std::array::from_fn(|c| {
                    let a = f32::from(row[left * 4 + c]);
                    let b = f32::from(row[right * 4 + c]);
                    a + (b - a) * part
                });
            }
        }
        Some(out)
    }
}

/// A weather variant is only meaningful alongside the main Overworld picture.
pub struct Lightmaps {
    overworld: Option<Palette>,
    nether: Option<Palette>,
    end: Option<Palette>,
    rain: Option<Palette>,
    thunder: Option<Palette>,
}

impl Lightmaps {
    /// Read the winning image at each resource path. Prefer current paths over MCPatcher's
    /// legacy directory, as for `color.properties`.
    pub fn load(
        root: &ResourceSource,
        decode: impl Fn(&[u8]) -> Option<(u32, u32, Vec<u8>)>,
    ) -> Option<Self> {
        let image = |name: &str| {
            let path = ["optifine", "mcpatcher"]
                .into_iter()
                .map(|dir| format!("assets/minecraft/{dir}/lightmap/{name}.png"))
                .find(|path| root.contains(path))?;
            let bytes = root.read_limited(&path, 16 << 20).ok()?;
            let (width, height, rgba) = decode(&bytes)?;
            if width == 0
                || !matches!(height, 32 | 64)
                || rgba.len() as u64 != u64::from(width) * u64::from(height) * 4
            {
                return None;
            }
            Some(Palette {
                width: width as usize,
                rgba,
            })
        };
        let overworld = image("world0");
        let nether = image("world-1");
        let end = image("world1");
        if overworld.is_none() && nether.is_none() && end.is_none() {
            return None;
        }
        Some(Self {
            rain: overworld.as_ref().and_then(|_| image("world0_rain")),
            thunder: overworld.as_ref().and_then(|_| image("world0_thunder")),
            overworld,
            nether,
            end,
        })
    }

    /// `thunder` is already scaled by rain. As a storm advances it replaces the rain,
    /// not the clear sky a second time. Without a thunder variant keep the rain picture.
    /// A missing world or a missing night-vision half leaves vanilla in charge.
    pub fn columns(
        &self,
        world: i32,
        (rain, thunder): (f32, f32),
        daylight: f32,
        flash: bool,
        flicker: f32,
        vision: bool,
    ) -> Option<Columns> {
        let sample = |p: &Palette| p.columns(daylight, flash, flicker, vision);
        let clear = match world {
            -1 => return sample(self.nether.as_ref()?),
            1 => return sample(self.end.as_ref()?),
            0 => self.overworld.as_ref()?,
            _ => return None,
        };
        let rain = rain.clamp(0.0, 1.0);
        // Fold a missing variant's weight into its fallback before sampling. In particular,
        // a pack with only world0.png needs just one pair of columns during weather changes.
        let storm = if self.thunder.is_some() {
            thunder.clamp(0.0, rain)
        } else {
            0.0
        };
        let wet = if self.rain.is_some() { rain } else { storm };
        let mut out = [[0.0; 3]; 32];
        for (palette, weight) in [
            (Some(clear), 1.0 - wet),
            (self.rain.as_ref(), wet - storm),
            (self.thunder.as_ref(), storm),
        ] {
            if weight == 0.0 {
                continue;
            }
            let palette = palette?;
            if weight == 1.0 {
                return sample(palette);
            }
            let columns = sample(palette)?;
            for (value, src) in out.iter_mut().flatten().zip(columns.iter().flatten()) {
                *value += src * weight;
            }
        }
        Some(out)
    }
}
