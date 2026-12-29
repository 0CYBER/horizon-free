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
    copies: FxHashMap<CopyKey, CopySource>,
}

// Group by the final orientation and scale as well as the model.
// A moving billboard can otherwise take the only
// slot for every copy of the same item, even a whole row of fixed ones.
#[derive(PartialEq, Eq, Hash)]
struct CopyKey {
    model: *const CachedStaticItem,
    basis: [u32; 9],
}

struct CopySource {
    // Keep the address unique even if resolve_static_stack evicts this entry.
    _model: Arc<CachedStaticItem>,
    inputs: Inputs,
    vertices: Option<Vec<Vertex>>,
}

#[derive(PartialEq)]
struct Inputs {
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
    /// Each copy supplies its own position and light.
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
        let key = CopyKey {
            model: Arc::as_ptr(&model),
            basis: Mat3::from_mat4(matrix).to_cols_array().map(f32::to_bits),
        };
        let inputs = Inputs {
            lights: sink.lights,
            tier: sink.tier,
            core: sink.core,
            glint: sink.glint,
        };
        let source = match self.copies.entry(key) {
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
                    // With no ambient light, WorldSink leaves just the quad's
                    // emission in the block-light byte.
                    light: 0,
                    ..*sink
                },
            );
            vertices
        });
        // transform_point3 adds the translation last. Adding it to the
        // untranslated points avoids rounding a previous world position.
        let translation = matrix.w_axis.truncate();
        let light = sink.light;
        sink.out.extend(vertices.iter().map(|&v| Vertex {
            pos: (translation + Vec3::from(v.pos)).to_array(),
            light: super::with_emission(light, v.light),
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
        // One luminous face, so lowering the light must keep its emission
        // without lighting the rest of the model.
        let mut widget = renderer
            .resolve_static_stack(&ItemStack::new("test:widget", 1), DisplayContext::Fixed)
            .unwrap()
            .state
            .clone();
        let LayerGeometry::Quads(baked) = &mut widget.layers[0].geometry else {
            unreachable!()
        };
        Arc::make_mut(baked).quads[0].light_emission = 7;
        let emitting = Arc::new(CachedStaticItem {
            state: widget,
            bounding_box: Default::default(),
        });
        let mut actual = Vec::new();
        let mut expected = Vec::new();
        for (i, dx) in [
            30.5, 0.13, -4.25, 0.0, 3.2, 0.8, 1.0, 1.45, 2.4, -0.75, 4.5, 0.9,
        ]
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
                let model = if item == "test:widget" && context == DisplayContext::Fixed {
                    emitting.clone()
                } else {
                    model
                };
                let pose = Mat4::from_translation(Vec3::new(dx, -dx, dx * 0.1))
                    * Mat4::from_rotation_y(if matches!(i, 4 | 8 | 10) { 0.25 } else { 1.75 })
                    * Mat4::from_scale(Vec3::new(0.7, 1.0, 0.2));
                let mut sink = WorldSink {
                    out: &mut expected,
                    light: if matches!(i, 3 | 9 | 11) {
                        0x0030
                    } else {
                        0xF0F0
                    },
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
        assert!(actual.iter().any(|v| v.light == 0x7030));
        assert!(actual.iter().any(|v| v.light == 0x0030));
        assert_eq!(
            bytemuck::cast_slice::<Vertex, u8>(&actual),
            bytemuck::cast_slice::<Vertex, u8>(&expected)
        );
    }
}
