//! The F3 screen's custom renderers (26.4 `DebugCustomRenderer`): the lightmap, the chunk
//! section map and the chunk load map.
use crate::{
    debug_layout::Widget,
    hud_layout::{GuiDraw, argb, fill},
    level_loading::Status,
};

/// `DebugEntryLightmapTexture`: the 16 by 16 texture at 64 by 64, sky light up and block light
/// right (the blit flips the texture's rows). `pixels` are RGBA rows of sky level by block level.
pub fn lightmap(pixels: &[u8; 16 * 16 * 4]) -> Widget {
    let draws = pixels
        .as_chunks::<4>()
        .0
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let (x, y) = ((i % 16) as i32 * 4, (15 - (i / 16) as i32) * 4);
            let color = argb(255, u32::from(p[0]), u32::from(p[1]), u32::from(p[2]));
            fill(x, y, x + 4, y + 4, color)
        })
        .collect();
    Widget {
        width: 64,
        height: 64,
        draws,
    }
}

/// What a column of the chunk section map is coloured by, in the order vanilla asks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SectionColumn {
    /// A section of it has a mesh to draw.
    pub meshed: bool,
    /// A section of it waits for, or is in, a compile.
    pub compiling: bool,
    /// The client holds its chunk.
    pub loaded: bool,
    /// Its light is on.
    pub lit: bool,
    /// One of its sections is in view: a white border.
    pub in_view: bool,
}

impl SectionColumn {
    /// `DebugEntryChunkSectionStatus.getColorForSection`.
    fn color(self) -> u32 {
        if self.meshed {
            0xFF00_FF00
        } else if self.compiling {
            0xFFFF_FF00
        } else if !self.loaded {
            0xFFFF_0000
        } else if !self.lit {
            0xFFFF_CCCC
        } else {
            0xFF00_0000
        }
    }
}

/// `DebugEntryChunkSectionStatus`: the columns within `radius` of the camera's, three pixels
/// each and two apart. `column` takes a column's offset from the camera's, x then z.
pub fn section_map(radius: i32, mut column: impl FnMut(i32, i32) -> SectionColumn) -> Widget {
    let mut draws = Vec::new();
    for dx in -radius..=radius {
        for dz in -radius..=radius {
            let c = column(dx, dz);
            let (x, y) = ((radius + dx) * 5, (radius + dz) * 5);
            if c.in_view {
                draws.push(fill(x - 1, y - 1, x + 4, y + 4, 0xFFFF_FFFF));
            }
            draws.push(fill(x, y, x + 3, y + 3, c.color()));
        }
    }
    let size = (radius * 2 + 1) * 5 - 2;
    Widget {
        width: size,
        height: size,
        draws,
    }
}

/// `DebugEntryChunkLoadStatus` (`LevelLoadingScreen.extractChunksForRendering` at 3 pixels and a
/// margin of 2, the centre marked): `statuses` holds the square of `radius` around the player,
/// column `x` of rows `z`.
pub fn load_map(radius: i32, statuses: &[Option<Status>]) -> Widget {
    let diameter = radius * 2 + 1;
    let size = diameter * 5 - 1;
    let center = size / 2;
    let start = center - (diameter * 5 - 2) / 2;
    let mut draws: Vec<GuiDraw> = vec![fill(
        center - 3,
        center - 3,
        center + 3,
        center + 3,
        0xFFFF_0000,
    )];
    for (i, status) in statuses.iter().enumerate() {
        let i = i as i32;
        let (x, y) = (start + i / diameter * 5, start + i % diameter * 5);
        let color = 0xFF00_0000 | status.map_or(0, Status::color);
        draws.push(fill(x, y, x + 3, y + 3, color));
    }
    Widget {
        width: size,
        height: size,
        draws,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lightmap_puts_full_sky_light_at_the_top_left() {
        let mut pixels = [0u8; 16 * 16 * 4];
        // Sky 15, block 0: the last row's first texel.
        pixels[15 * 64..15 * 64 + 4].copy_from_slice(&[10, 20, 30, 255]);
        let widget = lightmap(&pixels);
        assert_eq!((widget.width, widget.height), (64, 64));
        assert!(widget.draws.contains(&fill(0, 0, 4, 4, 0xFF0A_141E)));
    }

    #[test]
    fn a_section_map_column_is_coloured_by_its_first_missing_step() {
        let widget = section_map(1, |dx, dz| SectionColumn {
            meshed: (dx, dz) == (-1, -1),
            compiling: (dx, dz) == (-1, 0),
            loaded: (dx, dz) != (-1, 1),
            lit: (dx, dz) != (0, -1),
            in_view: (dx, dz) == (-1, -1),
        });
        assert_eq!(widget.width, 13);
        assert_eq!(
            widget.draws[..5],
            [
                fill(-1, -1, 4, 4, 0xFFFF_FFFF),
                fill(0, 0, 3, 3, 0xFF00_FF00),
                fill(0, 5, 3, 8, 0xFFFF_FF00),
                fill(0, 10, 3, 13, 0xFFFF_0000),
                fill(5, 0, 8, 3, 0xFFFF_CCCC),
            ]
        );
    }

    #[test]
    fn the_load_map_of_vanillas_radius_is_274_pixels() {
        let mut statuses = vec![None; 55 * 55];
        statuses[55] = Some(Status::Full);
        let widget = load_map(27, &statuses);
        assert_eq!((widget.width, widget.height), (274, 274));
        assert_eq!(widget.draws[0], fill(134, 134, 140, 140, 0xFFFF_0000));
        assert_eq!(widget.draws[1], fill(1, 1, 4, 4, 0xFF00_0000));
        assert_eq!(widget.draws[56], fill(6, 1, 9, 4, 0xFFFF_FFFF));
    }
}
