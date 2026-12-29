//! Repeated shop items. Submit in display spawn order, even when some displays
//! have special models, custom shaders or translucent layers.
use super::{
    CachedStaticItem, FxHashMap, Glint, HashMap, ItemRenderer, LayerGeometry, LayerRender, Mat3,
    Mat4, Rect, SpecialHost, Vec3, Vertex, WorldSink, submit_quads,
};
use std::sync::Arc;

/// One frame's live sprite rects and item geometry. Never hold a lock on the
/// renderer's static cache while submitting displays.
pub struct ItemDisplayFrame<'a> {
    renderer: &'a ItemRenderer,
    sprites: &'a HashMap<String, Rect>,
    copies: FxHashMap<*const CachedStaticItem, CopySource>,
}

struct CopySource {
    // Keep the address unique even if resolve_static_stack evicts this entry.
    _model: Arc<CachedStaticItem>,
    inputs: Inputs,
    vertices: Option<Vec<Vertex>>,
}

#[derive(PartialEq)]
struct Inputs {
    basis: Mat3,
    light: u32,
    lights: Option<(Vec3, Vec3)>,
    tier: u8,
    core: crate::hud::CoreModels,
    glint: Option<Glint>,
}

impl<'a> ItemDisplayFrame<'a> {
    pub fn new(renderer: &'a ItemRenderer, sprites: &'a HashMap<String, Rect>) -> Self {
        Self {
            renderer,
            sprites,
            copies: FxHashMap::default(),
        }
    }

    /// The resolved model includes the stack's tints, foil and display context.
    /// Position is the only input that can differ between two copies.
    pub fn submit(
        &mut self,
        model: Arc<CachedStaticItem>,
        host: &dyn SpecialHost,
        pose: Mat4,
        sink: &mut WorldSink<'_>,
    ) {
        use std::collections::hash_map::Entry;
        let state = &model.state;
        let [
            layer @ LayerRender {
                geometry: LayerGeometry::Quads(baked),
                ..
            },
        ] = state.layers.as_slice()
        else {
            return state.submit(self.renderer, self.sprites, host, pose, sink);
        };
        let draw = |m, sink: &mut WorldSink<'_>| {
            submit_quads(
                self.renderer,
                baked,
                layer,
                state.display,
                m,
                self.sprites,
                sink,
            );
        };
        let matrix = pose * layer.matrix;
        let inputs = Inputs {
            basis: Mat3::from_mat4(matrix),
            light: sink.light,
            lights: sink.lights,
            tier: sink.tier,
            core: sink.core,
            glint: sink.glint,
        };
        let source = match self.copies.entry(Arc::as_ptr(&model)) {
            Entry::Vacant(slot) => {
                // Don't allocate a vertex buffer for one-off displays.
                draw(matrix, sink);
                slot.insert(CopySource {
                    _model: model,
                    inputs,
                    vertices: None,
                });
                return;
            }
            Entry::Occupied(slot) => slot.into_mut(),
        };
        if source.inputs != inputs {
            return draw(matrix, sink);
        }
        let vertices = source.vertices.get_or_insert_with(|| {
            let mut vertices = Vec::with_capacity(baked.quads.len() * 4);
            let mut local = matrix;
            local.w_axis = glam::Vec4::W;
            draw(
                local,
                &mut WorldSink {
                    out: &mut vertices,
                    ..*sink
                },
            );
            vertices
        });
        // transform_point3 adds the translation last. Adding it to the
        // untranslated points avoids rounding a previous world position.
        let translation = matrix.w_axis.truncate();
        sink.out.extend(vertices.iter().map(|&v| Vertex {
            pos: (translation + Vec3::from(v.pos)).to_array(),
            ..v
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        item_render::{NoHost, tests::build_static_cache_pack},
        items::ItemStack,
    };
    use horizon_assets::item_model::DisplayContext;

    #[test]
    fn displayed_copies_keep_their_own_transform_light_and_glint() {
        let dir = tempfile::tempdir().unwrap();
        let renderer = build_static_cache_pack(dir.path(), "test:item/a", false, false);
        let rect = Rect {
            u0: 0.125,
            v0: 0.375,
            u1: 0.25,
            v1: 0.5,
            w: 16,
            h: 16,
        };
        let sprites = HashMap::from([("test:item/a".into(), rect), ("test:item/b".into(), rect)]);
        let mut frame = ItemDisplayFrame::new(&renderer, &sprites);
        let mut actual = Vec::new();
        let mut expected = Vec::new();
        for (i, dx) in [30.5, 0.13, -4.25, 0.0, 3.2, 0.8, 1.0, 1.45]
            .into_iter()
            .enumerate()
        {
            for item in ["test:widget", "test:foil_apple", "test:composite"] {
                let context = if i == 6 {
                    DisplayContext::Ground
                } else {
                    DisplayContext::Fixed
                };
                let model = renderer
                    .resolve_static_stack(&ItemStack::new(item, 1), context)
                    .unwrap();
                let pose = Mat4::from_translation(Vec3::new(dx, -dx, dx * 0.1))
                    * Mat4::from_rotation_y(if i == 4 { 0.25 } else { 1.75 })
                    * Mat4::from_scale(Vec3::new(0.7, 1.0, 0.2));
                let mut sink = WorldSink {
                    out: &mut expected,
                    light: if i == 3 { 0x00F0 } else { 0xF0F0 },
                    lights: Some(crate::block_entity_render::diffuse_lights(false)),
                    glint: Some(Glint {
                        speed: 0.5,
                        alpha: 0.75,
                        millis: if i == 5 { 450.0 } else { 250.0 },
                        scale: 0.5,
                    }),
                    tier: 0,
                    core: Default::default(),
                };
                model
                    .state
                    .submit(&renderer, &sprites, &NoHost, pose, &mut sink);
                frame.submit(
                    model,
                    &NoHost,
                    pose,
                    &mut WorldSink {
                        out: &mut actual,
                        ..sink
                    },
                );
            }
        }
        assert!(!actual.is_empty());
        assert_eq!(
            bytemuck::cast_slice::<Vertex, u8>(&actual),
            bytemuck::cast_slice::<Vertex, u8>(&expected)
        );
    }
}
