//! A text program's own core modifier blocks, independent of post-chain activation.
use crate::core_shader::{CoreProgram, other_binding};
use crate::resource_source::ResourceSource;
use horizon_polytone::{expr::Program, pack::Configs};
use std::collections::BTreeMap;

const GLOBALS: &str = "PolyGlobals";
const TEXT: &str = "assets/minecraft/polytone/shader_modifiers/core/text.json";

#[derive(Default)]
pub(crate) struct Modifiers {
    available: BTreeMap<String, Program>,
    // One slot per name actually read, shared by every variant of this generation.
    slots: Vec<(String, Option<Program>)>,
    configs: Configs,
}

impl Modifiers {
    pub(crate) fn read(root: &ResourceSource) -> Self {
        let mut result = Self::default();
        if let Ok(source) = root.read_to_string(TEXT) {
            match horizon_polytone::shaders::modifiers(&source) {
                Ok(mut programs) => {
                    // The shared block is not an expression slot.
                    programs.remove(GLOBALS);
                    result.available = programs;
                }
                Err(error) => log::warn!("{TEXT}: {error}"),
            }
        }
        if !result.available.is_empty() {
            result.configs =
                crate::packs::polytone_configs(&crate::packs::Source::Opened(root.clone()));
        }
        result
    }

    pub(crate) fn finish(mut self) -> Self {
        self.available.clear();
        self
    }

    pub(crate) fn provides(&self, name: &str) -> bool {
        name == GLOBALS
            || self.available.contains_key(name)
            || self.slots.iter().any(|s| s.0 == name)
    }

    /// `other` includes declarations behind inactive #ifdefs. Only give bindings to live
    /// blocks, and keep the translator's binding numbers even when there are gaps.
    pub(crate) fn register(
        &mut self,
        program: &mut CoreProgram,
        used: &[String],
    ) -> Result<(), String> {
        for module in [&mut program.vertex, &mut program.fragment] {
            for (_, global) in module.global_variables.iter_mut() {
                let Some(binding) = global.binding.as_mut() else {
                    continue;
                };
                let Some(offset) = binding.binding.checked_sub(other_binding(0)) else {
                    continue;
                };
                let Some(name) = program.other.get((offset / 2) as usize) else {
                    continue;
                };
                if !used.contains(name) {
                    continue;
                }
                let naga::TypeInner::Struct { members, span } = &module.types[global.ty].inner
                else {
                    return Err(format!("{name} is not a uniform block"));
                };
                let valid = if name == GLOBALS {
                    use naga::{Scalar, TypeInner, VectorSize};
                    let mat = TypeInner::Matrix {
                        columns: VectorSize::Quad,
                        rows: VectorSize::Quad,
                        scalar: Scalar::F32,
                    };
                    let float = TypeInner::Scalar(Scalar::F32);
                    let vec3 = |scalar| TypeInner::Vector {
                        size: VectorSize::Tri,
                        scalar,
                    };
                    *span == 176
                        && members
                            .iter()
                            .map(|m| m.offset)
                            .eq([0, 64, 128, 132, 136, 144, 160])
                        && members.iter().map(|m| &module.types[m.ty].inner).eq([
                            &mat,
                            &mat,
                            &float,
                            &float,
                            &float,
                            &vec3(Scalar::I32),
                            &vec3(Scalar::F32),
                        ])
                } else {
                    members.len() == 1
                        && matches!(
                            module.types[members[0].ty].inner,
                            naga::TypeInner::Scalar(naga::Scalar::F32)
                        )
                };
                if !valid || global.space != naga::AddressSpace::Uniform {
                    return Err(format!("unsupported layout for {name}"));
                }
                binding.group = 1;
            }
        }
        for name in used {
            if !self.slots.iter().any(|s| s.0 == *name) {
                self.slots.push((name.clone(), self.available.remove(name)));
            }
        }
        Ok(())
    }
}

impl super::TextShaders {
    pub fn needs_frame(&self) -> bool {
        !self.modifiers.slots.is_empty()
    }

    /// Evaluate once for both the HUD and world. Resetting a HUD batch also clears its slots,
    /// so menus and loading frames never inherit the last world's data.
    pub fn prepare_frame(
        &self,
        batch: &mut crate::hud::HudBatch,
        frame: &crate::environment::Frame,
        globals: &crate::polytone_post::PolyGlobals,
    ) {
        batch.text_blocks.clear();
        for (_, program) in &self.modifiers.slots {
            let mut slot = [0; 256];
            if let Some(program) = program {
                let value = crate::environment::eval_frame(program, frame, &self.modifiers.configs)
                    .map_or(0.0, |v| v.num()) as f32;
                slot[..4].copy_from_slice(&value.to_le_bytes());
            } else {
                globals.write_block(&mut slot);
            }
            batch.text_blocks.push(slot);
        }
    }
}

/// The page group remains common to all world programs. A second group per program lets
/// different variants use different blocks without spending the device's limit on their union.
pub(crate) struct Bindings {
    pub(crate) layout: wgpu::BindGroupLayout,
    pub(crate) group: wgpu::BindGroup,
}

impl Bindings {
    pub(crate) fn new(
        device: &wgpu::Device,
        program: &CoreProgram,
        modifiers: &Modifiers,
        buffer: &wgpu::Buffer,
    ) -> Option<Self> {
        let mut entries = Vec::new();
        let mut resources = Vec::new();
        for (index, name) in program.other.iter().enumerate() {
            let binding = other_binding(index);
            if ![&program.vertex, &program.fragment].iter().any(|module| {
                module
                    .global_variables
                    .iter()
                    .any(|(_, g)| g.binding == Some(naga::ResourceBinding { group: 1, binding }))
            }) {
                continue;
            }
            let slot = modifiers.slots.iter().position(|s| s.0 == *name)?;
            let size = wgpu::BufferSize::new(if name == GLOBALS { 176 } else { 16 });
            entries.push(wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: size,
                },
                count: None,
            });
            resources.push(wgpu::BindGroupEntry {
                binding,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer,
                    offset: 1024 + slot as u64 * 256,
                    size,
                }),
            });
        }
        if entries.is_empty() {
            return None;
        }
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Resource pack text modifiers"),
            entries: &entries,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Resource pack text modifiers"),
            layout: &layout,
            entries: &resources,
        });
        Some(Self { layout, group })
    }
}

pub(crate) fn buffer_size(modifiers: &Modifiers) -> u64 {
    1024 + modifiers.slots.len() as u64 * 256
}

pub(crate) fn upload(
    batch: &crate::hud::HudBatch,
    buffer: &wgpu::Buffer,
    mut write: impl FnMut(u64, &[u8]),
) {
    if buffer.size() == 1024 {
        return;
    }
    if batch.text_blocks.is_empty() {
        for offset in (1024..buffer.size()).step_by(256) {
            write(offset, &[0; 256]);
        }
    } else {
        write(1024, bytemuck::cast_slice(&batch.text_blocks));
    }
}
