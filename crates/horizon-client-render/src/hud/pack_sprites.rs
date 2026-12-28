//! `minecraft:gui` as seen by a pack's `GUI_TEXTURED` shader. The shared Horizon atlas
//! (fonts, items, dynamic slots, etc.) is still the native fallback, not the shader's `Sampler0`.
use super::{HudAtlas, HudBatch, Rect, TextureFlags, atlas_bytes, atlas_limit, gui_id, pictures};
use crate::sprites::SpriteAnimation;
use std::{collections::HashMap, sync::Arc};

const MISSING: &str = "missingno";
// The GUI atlas uses mip level 0 and nearest sampling; Stitcher adds one texel on each side.
pub(super) const PADDING: u32 = 1;

/// Where vanilla's `SpriteLoader.stitch` puts the GUI atlas's sprites (mip level 0, no anisotropic
/// filtering). `tools/test_gui_atlas_parity.py` compares it with the game's.
pub struct GuiAtlasLayout {
    pub width: u32,
    pub height: u32,
    /// Each sprite's place, in the order given. `None`: vanilla's `Stitcher` left it out, and
    /// `TextureAtlas.getSprite` answers `missingno` for it.
    pub sprites: Vec<Option<Rect>>,
}

impl GuiAtlasLayout {
    /// The atlas of these sprite ids and texel sizes, or `None` when it is over `max` texels a side.
    pub fn new(sprites: &[(&str, [u32; 2])], max: u32) -> Option<Self> {
        // Identifier.compareTo orders by path, then namespace.
        let key = |i: usize| {
            let id = sprites[i].0;
            let (namespace, path) = id.split_once(':').unwrap_or(("minecraft", id));
            (path, namespace)
        };
        let mut order: Vec<usize> = (0..sprites.len()).collect();
        order.sort_unstable_by(|&a, &b| key(a).cmp(&key(b)));
        let sizes: Vec<_> = order.iter().map(|&i| sprites[i].1).collect();
        let stitched = crate::gfx::stitch_rectangles(&sizes, 0, 0, max)?;
        debug_assert_eq!(stitched.padding, PADDING);
        let (width, height) = (stitched.width, stitched.height);
        let mut placed = vec![None; sprites.len()];
        for ((i, [w, h]), holder) in order.into_iter().zip(sizes).zip(stitched.holders) {
            placed[i] = holder.map(|[x, y]| {
                let (x, y) = (x + PADDING, y + PADDING);
                Rect {
                    u0: x as f32 / width as f32,
                    v0: y as f32 / height as f32,
                    u1: (x + w) as f32 / width as f32,
                    v1: (y + h) as f32 / height as f32,
                    w,
                    h,
                }
            });
        }
        Some(Self {
            width,
            height,
            sprites: placed,
        })
    }

    /// The four vertices (`x, y, u, v`, in `gl_VertexID` order) a pack's shader gets for the region
    /// `[x, y, w, h]` of a sprite `size` GUI pixels large drawn at `at`; the parity probe's view of
    /// what [`GuiQuad::draw`] records.
    pub fn vertices(sprite: Rect, size: [f32; 2], src: [f32; 4], at: [f32; 4]) -> Vec<[f32; 4]> {
        let picture = Arc::new(pictures::Picture {
            id: 0,
            width: 1,
            height: 1,
            pixels: Vec::new(),
            pack_only: true,
            flags: TextureFlags::default(),
        });
        let mut batch = HudBatch::scratch([1, 1]);
        GuiQuad {
            native: sprite,
            pack: Some((&picture, sprite)),
        }
        .crop(size, src)
        .draw(&mut batch, at, u32::MAX);
        // The native quad's two triangles come first; the pack quad's are corners 0 1 2, 0 2 3.
        let quad = batch.vertices.get(6..12).unwrap_or_default();
        [0, 1, 2, 5]
            .iter()
            .filter_map(|&i| quad.get(i))
            .map(|v: &super::HudVertex| [v.pos[0], v.pos[1], v.uv[0], v.uv[1]])
            .collect()
    }
}

pub(super) struct PackSpriteAtlas {
    pub(super) picture: Arc<pictures::Picture>,
    rects: HashMap<String, Rect>,
    pub(super) animated: Vec<(Rect, SpriteAnimation)>,
}

pub(super) struct Animation {
    pub(super) picture_id: u64,
    pub(super) sprites: Vec<AnimatedSprite>,
    pub(super) clock: Option<Clock>,
}

pub(super) struct Clock {
    pub(super) tick: u64,
    pub(super) day_time: i64,
    pub(super) screen_time: i64,
    pub(super) weather: f32,
}

pub(super) struct AnimatedSprite {
    pub(super) rect: Rect,
    pub(super) animation: SpriteAnimation,
    pub(super) previous: Option<(usize, usize, u32)>,
}

impl PackSpriteAtlas {
    pub(super) fn animation(&self) -> Animation {
        Animation {
            picture_id: self.picture.id,
            clock: None,
            sprites: self
                .animated
                .iter()
                .map(|(rect, animation)| AnimatedSprite {
                    rect: *rect,
                    animation: animation.clone(),
                    previous: None,
                })
                .collect(),
        }
    }

    pub(super) fn new(atlas: &HudAtlas) -> Option<Self> {
        let missing = atlas.sprites.get(super::MISSING_SPRITE).copied()?;
        let mut sprites: Vec<_> = atlas
            .gui_sprites
            .iter()
            .filter_map(|(id, rect)| Some((id.as_str(), (*rect)?)))
            .filter(|(id, _)| *id != MISSING)
            .collect();
        sprites.push((MISSING, missing));
        let rect_key = |r: Rect| [r.u0, r.v0].map(f32::to_bits);
        let animations: HashMap<_, _> = atlas
            .sprite_animations
            .iter()
            .map(|(r, animation)| (rect_key(*r), animation))
            .collect();
        let sizes: Vec<_> = sprites
            .iter()
            .map(|&(id, r)| {
                let (w, h) = r.texels((atlas.width, atlas.height));
                // The shared atlas squares an animation's frames; vanilla keeps their own shape.
                let shape = animations
                    .get(&rect_key(r))
                    .and_then(|animation| animation.frame_shape())
                    .filter(|shape| w == h && shape.iter().max() == Some(&w));
                (id, shape.unwrap_or([w, h]))
            })
            .collect();
        let layout = GuiAtlasLayout::new(&sizes, atlas_limit())
            .and_then(|l| Some((atlas_bytes(l.width, l.height)?, l)));
        let Some((bytes, layout)) = layout else {
            log::warn!("GUI atlas does not fit: GUI sprites will draw without the pack shader");
            return None;
        };
        let (width, height) = (layout.width, layout.height);
        let mut pixels = vec![0; bytes];
        let mut rects = HashMap::with_capacity(sprites.len());
        let mut animated = Vec::new();
        let mut scratch = Vec::new();
        for (((id, r), (_, [w, h])), rect) in sprites.into_iter().zip(sizes).zip(layout.sprites) {
            let Some(rect) = rect else { continue };
            let x = (rect.u0 * width as f32).round() as u32 - PADDING;
            let y = (rect.v0 * height as f32).round() as u32 - PADDING;
            let animation = animations.get(&rect_key(r)).copied();
            let (source, stride, origin) = match animation {
                Some(animation) => {
                    let first = animation.frame_pixels(animation.frame(0), w, h, &mut scratch);
                    (first, w, [0, 0])
                }
                None => (
                    atlas.pixels.as_slice(),
                    atlas.width,
                    [r.u0 * atlas.width as f32, r.v0 * atlas.height as f32]
                        .map(|at| at.round() as u32),
                ),
            };
            for row in 0..h + 2 * PADDING {
                let source_y = origin[1] + row.saturating_sub(PADDING).min(h - 1);
                let at = ((source_y * stride + origin[0]) * 4) as usize;
                let dst = (((y + row) * width + x) * 4) as usize;
                pad_row(
                    &source[at..at + w as usize * 4],
                    &mut pixels[dst..dst + (w + 2 * PADDING) as usize * 4],
                );
            }
            rects.insert(id.to_owned(), rect);
            if let Some(animation) = animation {
                animated.push((rect, animation.clone()));
            }
        }
        Some(Self {
            picture: Arc::new(pictures::Picture {
                id: pictures::next_picture_id(),
                width,
                height,
                pixels,
                pack_only: true,
                flags: TextureFlags {
                    blur: false,
                    clamp: true,
                },
            }),
            rects,
            animated,
        })
    }
}

pub(super) fn pad_row(source: &[u8], dest: &mut [u8]) {
    let edge = PADDING as usize * 4;
    dest[..edge].copy_from_slice(&source[..edge]);
    dest[edge..edge + source.len()].copy_from_slice(source);
    dest[edge + source.len()..].copy_from_slice(&source[source.len() - edge..]);
}

/// A GUI atlas quad with both UVs, retaining the native draw if shader installation fails.
/// Crops for bars, tiles and nine-slices operate independently in the two atlases.
#[derive(Clone, Copy)]
pub(crate) struct GuiQuad<'a> {
    pub(crate) native: Rect,
    pack: Option<(&'a Arc<pictures::Picture>, Rect)>,
}

impl<'a> GuiQuad<'a> {
    pub(crate) fn native(rect: Rect) -> Self {
        Self {
            native: rect,
            pack: None,
        }
    }

    pub(crate) fn sprite(atlas: &'a HudAtlas, id: &str, native: Rect) -> Self {
        Self {
            native,
            pack: atlas.pack_sprite_atlas.as_ref().and_then(|pack| {
                let id = gui_id(id);
                let rect = pack.rects.get(id).or_else(|| {
                    atlas.gui_sprites.get(id)?.as_ref()?;
                    pack.rects.get(MISSING)
                })?;
                Some((&pack.picture, *rect))
            }),
        }
    }

    pub(crate) fn packed(atlas: &'a HudAtlas, key: &str) -> Option<Self> {
        let (namespace, path) = key.split_once(':').unwrap_or(("minecraft", key));
        let Some(path) = path.strip_prefix("gui/sprites/") else {
            return Some(Self::native(*atlas.sprites.get(key)?));
        };
        let qualified;
        let id = if namespace == "minecraft" {
            path
        } else {
            qualified = format!("{namespace}:{path}");
            &qualified
        };
        let native = atlas.gui_sprite_or_packed(id, key)?;
        Some(Self::sprite(atlas, id, native))
    }

    pub(crate) fn crop(self, size: [f32; 2], src: [f32; 4]) -> Self {
        // `TextureAtlasSprite.getU(x / width)`, in vanilla's order of operations: a shader may turn
        // the UVs back into texels.
        let region = |r: Rect| {
            let [x, y, w, h] = src;
            let u = |x: f32| r.u0 + (r.u1 - r.u0) * (x / size[0]);
            let v = |y: f32| r.v0 + (r.v1 - r.v0) * (y / size[1]);
            Rect {
                u0: u(x),
                v0: v(y),
                u1: u(x + w),
                v1: v(y + h),
                w: w as u32,
                h: h as u32,
            }
        };
        Self {
            native: crate::ui::sub(self.native, size, src),
            pack: self.pack.map(|(picture, rect)| (picture, region(rect))),
        }
    }

    pub(crate) fn draw(self, batch: &mut HudBatch, [x, y, w, h]: [f32; 4], color: u32) {
        let start = batch.vertices.len();
        batch.rect_uv(x, y, w, h, self.native, color);
        if let Some((picture, r)) = self.pack.filter(|_| w > 0.0 && h > 0.0) {
            batch.record_pack_quad(picture, start, [x, y, w, h], r, color);
        }
    }
}
