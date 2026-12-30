//! Load draw, geometry and compute programs and resolve shadow variants.
use super::{
    ComputeProgram, Config, FULL, GameInputs, GbuffersInputs, Group, IndirectDispatch, Loader,
    ModPassSlot, PostProgram, Preprocessed, Program, Properties, SHADOW_CUTOUT, SHADOW_SAMPLERS,
    SHADOW_SOLID, Target, blend, buffer_blends, config, enabled, flips, preprocess, scale,
    translate_composite, translate_gbuffers, translate_shadow,
};

/// Whether the shadow pass runs (2.5) and, when it does, its programs: `shadow_solid` and
/// `shadow_cutout` (spec 2.4, falling back to `shadow`), `shadow_water`, `shadow_entities`, and
/// `shadow_block`. On Apple's tiled GPUs (`split_terrain_parts`), a safe one-pass `shadow`
/// terrain program is also split when solid terrain becomes discard-free while cutout keeps
/// its alpha test, restoring hidden-surface removal on opaque shadow casters.
pub(super) fn load_shadow(loader: &mut Loader<'_>, inputs: &GameInputs) {
    let terrain = inputs.terrain.as_ref();
    let entities = inputs.entities.as_ref();
    let geometry = [&inputs.terrain_geometry, &inputs.entity_geometry].map(Option::as_ref);
    let post = &*loader.post;
    let gbuffers = [
        &post.terrain,
        &post.terrain_cutout,
        &post.water,
        &post.sky,
        &post.sky_textured,
        &post.entities,
        &post.block,
        &post.block_translucent,
        &post.entities_translucent,
        &post.particles,
        &post.particles_translucent,
        &post.beacon_beam,
        &post.damaged_block,
        &post.clouds,
        &post.weather,
        &post.hand,
        &post.hand_water,
    ];
    // A program's compute stages count as its other stages do: Iris 1.11.7 drew the shadow map
    // for a probe pack of ours whose only reader of it was `prepare.csh` (#10490).
    let image_reads = |interface: &crate::Interface| {
        interface.images.iter().any(|image| {
            matches!(
                image.before.as_deref().unwrap_or(&image.name),
                "shadowcolorimg0" | "shadowcolorimg1"
            )
        })
    };
    let reads = post
        .mod_programs
        .iter()
        .any(|m| m.slot == ModPassSlot::Shadow)
        || (post.programs.iter())
            .chain(gbuffers.into_iter().flatten())
            .chain(post.mod_programs.iter().map(|m| &m.program))
            .flat_map(|p| {
                let stages = p.program.iter().map(|q| &q.interface);
                stages.chain(p.compute.iter().map(|(_, c)| &c.interface))
            })
            .any(|i| {
                i.samplers.iter().any(|s| {
                    SHADOW_SAMPLERS.contains(&s.name.as_str())
                        || config::shadow_color(&s.name)
                            .is_some_and(|n| n < loader.post.shadow_colors)
                }) || image_reads(i)
            })
        || post.lines.iter().any(|program| {
            program
                .program
                .iter()
                .map(|stage| &stage.interface)
                .chain(program.compute.iter().map(|(_, stage)| &stage.interface))
                .any(image_reads)
        });
    let forced = match loader.properties.get("shadow.enabled").map(str::trim) {
        Some("true") => Some(true),
        Some("false") => Some(false),
        _ => None,
    };
    let on = forced.unwrap_or(reads);
    loader.post.shadow_pass = on;
    if !on {
        // Observed in probe packs of ours (p9063a, p9063c), not a rule Iris states: Iris 1.11.7
        // honoured a `colortexNFormat` declared only in `shadow.fsh` or `shadowcomp.fsh` of a
        // pack Horizon runs without a shadow pass. So the colortex formats of the shadow
        // programs' fragment shaders are read here, with `shadow.fsh`'s shadow settings
        // (`shadowDistance` and `sunPathRotation` probed, #10490), and nothing else of them
        // (nothing else was probed). The other shadow programs' files were not probed; they are
        // read as `shadow`, formats only.
        let names = [
            "shadow",
            "shadow_solid",
            "shadow_cutout",
            "shadow_water",
            "shadow_entities",
            "shadow_block",
        ]
        .map(str::to_owned)
        .into_iter()
        .chain(std::iter::once("shadowcomp".to_owned()))
        .chain((1..=99).map(|n| format!("shadowcomp{n}")));
        for name in names {
            // `shadow.fsh`'s shadow settings count too (`Config::read_formats_and_shadow`).
            let shadow = name == "shadow";
            loader.read_formats(&name, shadow);
        }
        return;
    }
    let names =
        std::iter::once("shadowcomp".to_owned()).chain((1..=99).map(|n| format!("shadowcomp{n}")));
    for name in names {
        let program = loader.load(name, Group::ShadowComp, |v, f| {
            translate_composite(v, f, Target::Buffers)
        });
        loader.post.shadow_comp.extend(program);
    }
    let properties = loader.properties;
    let solid_stage = Some(crate::render_stage("TERRAIN_SOLID") as i32);
    let water_stage = Some(crate::render_stage("TERRAIN_TRANSLUCENT") as i32);
    let with_stage = |inputs: &GbuffersInputs, stage: Option<i32>| {
        let mut inputs = inputs.clone();
        inputs.const_draw_stage = inputs.const_draw_stage.or(stage);
        inputs
    };
    // `shadowTerrain`, `shadowTranslucent`, `shadowEntities` and `shadowBlockEntities` (3.2)
    // leave their part out of the shadow pass; all are on by default (OQ-19). `shadowPlayer`
    // and `shadowLightBlockEntities` (E, off by default) keep the player, and block entities
    // that emit light, when the first two are off.
    let keep = |key: &str| properties.get(key).is_none_or(|v| v.trim() != "false");
    let set = |key: &str| properties.get(key).is_some_and(|v| v.trim() == "true");
    let only_player = !keep("shadowEntities") && set("shadowPlayer");
    let only_lit = !keep("shadowBlockEntities") && set("shadowLightBlockEntities");
    let split_shadow = loader.has("shadow_solid") || loader.has("shadow_cutout");
    if split_shadow && loader.has("shadow") {
        // Read generic `shadow`'s full vertex and fragment configuration once up front, then skip
        // re-applying `"shadow"` when later shadow roles fall back to it so specialized
        // `shadow_solid`/`shadow_cutout` settings keep precedence and no `shadow.fsh`/`shadow.vsh`
        // setting (such as `colortex4Clear=false` or half-lives) is lost.
        loader.read_program_config("shadow");
        loader.skip_shadow_config = true;
    }
    let [has_shadow_solid, has_shadow_cutout] =
        [&SHADOW_SOLID, &SHADOW_CUTOUT].map(|chain| chain.iter().any(|n| loader.has(n)));
    let one_pass_shadow = inputs
        .terrain_one_pass
        .as_ref()
        .map(|both| with_stage(both, solid_stage));
    let shadow_terrain_fallback = terrain.map(|t| with_stage(t, solid_stage));
    let mut lone = None;
    let (shadow, shadow_cutout) = if !keep("shadowTerrain") {
        (None, None)
    } else {
        let parts = inputs
            .terrain_parts
            .as_ref()
            .filter(|_| split_shadow || inputs.split_terrain_parts);
        match parts {
            Some([solid_in, cut_in]) if !split_shadow => {
                // On Apple's tiled GPUs (`split_terrain_parts`), try splitting a one-pass `shadow`
                // program only when solid terrain becomes discard-free while cutout retains a
                // discard (restoring HSR/early-Z for opaque casters without extra work for
                // shaders whose explicit discards remain in solid). Any failure or ineligibility
                // (for example constant-folding `alphaTestRef = 0.0` in a dead branch) falls back
                // cleanly to the combined program.
                let notes_before = loader.post.notes.len();
                let config_before = loader.post.config.clone();
                let solid_in = with_stage(solid_in, solid_stage);
                let cut_in = with_stage(cut_in, solid_stage);
                let solid =
                    loader.load_shadow_program(&["shadow"], Some(&solid_in), geometry[0], false);
                let split_ok = if let Some(s) = solid
                    && can_synthetically_split(&s, properties)
                    && !fragment_may_kill(&s)
                {
                    let notes_after_solid = loader.post.notes.len();
                    let config_after_solid = loader.post.config.clone();
                    let cut = loader.load_shadow_program(
                        &[s.name.as_str()],
                        Some(&cut_in),
                        geometry[0],
                        true,
                    );
                    loader.post.config = config_after_solid;
                    match cut {
                        Some(c) if fragment_may_kill(&c) => {
                            loader.post.notes.truncate(notes_after_solid);
                            Some((s, c))
                        }
                        _ => None,
                    }
                } else {
                    None
                };
                if let Some((s, c)) = split_ok {
                    (Some(s), Some(c))
                } else {
                    loader.post.notes.truncate(notes_before);
                    loader.post.config = config_before;
                    let combined = match &one_pass_shadow {
                        Some(both) => {
                            loader.load_shadow_program(&["shadow"], Some(both), geometry[0], true)
                        }
                        None => loader.load_shadow_program(
                            &["shadow"],
                            shadow_terrain_fallback.as_ref(),
                            geometry[0],
                            true,
                        ),
                    };
                    (combined, None)
                }
            }
            Some([solid_in, cut_in]) => {
                let solid_in = with_stage(solid_in, solid_stage);
                let cut_in = with_stage(cut_in, solid_stage);
                let solid =
                    loader.load_shadow_program(&SHADOW_SOLID, Some(&solid_in), geometry[0], false);
                let cut =
                    loader.load_shadow_program(&SHADOW_CUTOUT, Some(&cut_in), geometry[0], true);
                let one = match (&solid, &cut) {
                    (Some(p), None) => Some((p.name.clone(), "cutout", has_shadow_cutout)),
                    (None, Some(p)) => Some((p.name.clone(), "solid", has_shadow_solid)),
                    _ => None,
                };
                match one {
                    Some((name, other, false)) => {
                        lone = Some(format!(
                            "{name}: no program for {other} shadow terrain; nothing casts it"
                        ));
                        (solid, cut)
                    }
                    Some((name, other, true)) => {
                        lone = Some(format!(
                            "{name}: {other} shadow terrain's program didn't load; the shadow map stays clear"
                        ));
                        (None, None)
                    }
                    None => (solid, cut),
                }
            }
            None => match &one_pass_shadow {
                Some(both) => (
                    loader.load_shadow_program(&["shadow"], Some(both), geometry[0], true),
                    None,
                ),
                None => (
                    loader.load_shadow_program(
                        &["shadow"],
                        shadow_terrain_fallback.as_ref(),
                        geometry[0],
                        true,
                    ),
                    None,
                ),
            },
        }
    };
    loader.post.notes.extend(lone);
    // Its water keeps out of the boats' water patches (`GbuffersInputs::water_patches`).
    let water_inputs = terrain.map(|t| GbuffersInputs {
        water_patches: true,
        ..with_stage(t, water_stage)
    });
    let water_plain_inputs = terrain.map(|t| with_stage(t, water_stage));
    let water = keep("shadowTranslucent")
        .then(|| {
            loader.load_shadow_program(
                &["shadow_water", "shadow"],
                water_inputs.as_ref(),
                geometry[0],
                false,
            )
        })
        .flatten();
    let shadow_entities = (keep("shadowEntities") || only_player)
        .then(|| {
            loader.load_shadow_program(&["shadow_entities", "shadow"], entities, geometry[1], true)
        })
        .flatten();
    let shadow_block = (keep("shadowBlockEntities") || only_lit)
        .then(|| {
            loader.load_shadow_program(&["shadow_block", "shadow"], entities, geometry[1], true)
        })
        .flatten();
    let water_plain = water.as_ref().and_then(|_| {
        loader.load_shadow_program(
            &["shadow_water", "shadow"],
            water_plain_inputs.as_ref(),
            geometry[0],
            false,
        )
    });
    // A GPU whose inter-stage output limit refuses combined `shadow` with `hz_cutout` falls
    // back to the plain uniform-alpha-test `shadow` variant without the extra varying.
    // Restore both notes and config after this speculative build so a plain-only error cannot
    // pollute diagnostics when combined `shadow` succeeded.
    let shadow_plain = (shadow.as_ref().is_some_and(|p| p.name == "shadow")
        && shadow_cutout.is_none()
        && one_pass_shadow.is_some())
    .then(|| {
        let notes_before = loader.post.notes.len();
        let config_before = loader.post.config.clone();
        let plain = loader.load_shadow_program(
            &["shadow"],
            shadow_terrain_fallback.as_ref(),
            geometry[0],
            true,
        );
        loader.post.notes.truncate(notes_before);
        loader.post.config = config_before;
        plain
    })
    .flatten();
    // The plain one's notes are the patched one's again: each once.
    let mut seen = std::collections::HashSet::new();
    loader.post.notes.retain(|n| seen.insert(n.clone()));
    if shadow.is_none() && shadow_cutout.is_none() && terrain.is_some() {
        loader
            .post
            .notes
            .push("shadow: no program; the shadow map stays clear".to_owned());
    }
    loader.geometry = None;
    loader.skip_shadow_config = false;
    loader.post.shadow = shadow;
    loader.post.shadow_plain = shadow_plain;
    loader.post.shadow_cutout = shadow_cutout;
    loader.post.shadow_water = water;
    loader.post.shadow_water_plain = water_plain;
    loader.post.shadow_entities = shadow_entities;
    loader.post.shadow_block = shadow_block;
    loader.post.shadow_only_player = only_player;
    loader.post.shadow_only_lit_blocks = only_lit;
}

/// Whether a translated fragment stage writes `gl_FragDepth`.
fn writes_frag_depth(module: &naga::Module) -> bool {
    let is_frag_depth = |binding: Option<&naga::Binding>| {
        matches!(
            binding,
            Some(naga::Binding::BuiltIn(naga::BuiltIn::FragDepth))
        )
    };
    module.entry_points.iter().any(|ep| {
        ep.stage == naga::ShaderStage::Fragment
            && ep.function.result.as_ref().is_some_and(|res| {
                is_frag_depth(res.binding.as_ref())
                    || matches!(
                        &module.types[res.ty].inner,
                        naga::TypeInner::Struct { members, .. }
                            if members.iter().any(|m| is_frag_depth(m.binding.as_ref()))
                    )
            })
    })
}

/// Whether a program's fragment stage contains any `Statement::Kill` (`discard`).
fn fragment_may_kill(program: &PostProgram) -> bool {
    fn block_has_kill(block: &naga::Block) -> bool {
        block.iter().any(|stmt| match stmt {
            naga::Statement::Kill => true,
            naga::Statement::Block(b) => block_has_kill(b),
            naga::Statement::If { accept, reject, .. } => {
                block_has_kill(accept) || block_has_kill(reject)
            }
            naga::Statement::Switch { cases, .. } => cases.iter().any(|c| block_has_kill(&c.body)),
            naga::Statement::Loop {
                body, continuing, ..
            } => block_has_kill(body) || block_has_kill(continuing),
            _ => false,
        })
    }
    let Some(compiled) = &program.program else {
        return false;
    };
    compiled
        .fragment
        .entry_points
        .iter()
        .any(|ep| ep.stage == naga::ShaderStage::Fragment && block_has_kill(&ep.function.body))
        || compiled
            .fragment
            .functions
            .iter()
            .any(|(_, f)| block_has_kill(&f.body))
}

/// Whether a resolved one-pass terrain or shadow program can be synthetically split into solid
/// (drawn first) and cutout (drawn second) passes — matching Iris's solid-before-cutout layer
/// order: no explicit `alphaTest.<name>` override (so solid and cutout actually differ), no
/// program or per-buffer blending (reordering opaque before cutout is order-sensitive), no
/// `gl_FragDepth` output (writing depth disables early-Z anyway and can change equal-depth
/// `LessEqual` winners across reordered parts), no geometry stage, and no storage images or
/// storage buffers (which would change snapshot boundaries or run vertex storage writes twice on
/// distant tiles). Opaque `Group::Gbuffers` and `Group::Shadow` passes cannot sample their own
/// `DRAWBUFFERS` attachments (the renderer binds them to the blank stand-in), so declaring a
/// shared `uniforms.glsl` sampler such as `colortex6` does not block splitting.
pub(super) fn can_synthetically_split(program: &PostProgram, properties: &Properties) -> bool {
    if program.geometry_triangles > 0 {
        return false;
    }
    if properties
        .get(&format!("alphaTest.{}", program.name))
        .and_then(|v| crate::AlphaTest::parse(v.trim()))
        .is_some()
    {
        return false;
    }
    if blend(properties, &program.name).flatten().is_some()
        || program.buffer_blends.iter().any(|(_, b)| b.is_some())
    {
        return false;
    }
    let Some(compiled) = &program.program else {
        return false;
    };
    compiled.interface.images.is_empty()
        && compiled.interface.buffers.is_empty()
        && !writes_frag_depth(&compiled.fragment)
}

fn append_notes(notes: &mut Vec<String>, messages: &[crate::Error]) {
    notes.extend(
        messages
            .iter()
            .map(|e| format!("{}:{}: {}", e.file, e.line, e.message)),
    );
}

fn translated<T>(
    result: Result<T, Vec<crate::Error>>,
    notes: &mut Vec<String>,
    name: &str,
) -> Option<T> {
    match result {
        Ok(program) => Some(program),
        Err(errors) => {
            append_notes(notes, &errors);
            notes.push(format!("{name}: skipped"));
            None
        }
    }
}

impl Loader<'_> {
    fn draw_program(
        &self,
        name: String,
        group: Group,
        program: Program,
        buffers: Vec<u32>,
    ) -> PostProgram {
        PostProgram {
            buffer_blends: buffer_blends(self.properties, &name),
            flips: flips(self.properties, &name),
            scale: scale(self.properties, &name, group),
            name,
            group,
            program: Some(program),
            buffers,
            blend: None,
            vanilla_sky_blends: false,
            vanilla_translucent_parts: false,
            mipmaps: 0,
            compute: Vec::new(),
            geometry_triangles: 0,
        }
    }

    fn load_shadow_program(
        &mut self,
        names: &[&str],
        inputs: Option<&GbuffersInputs>,
        geometry: Option<&crate::GeometryInputs>,
        cutout: bool,
    ) -> Option<PostProgram> {
        let inputs = inputs?;
        let shadow_cut = Some(crate::AlphaTest {
            op: ">",
            reference: 0.1,
        });
        names.iter().find_map(|name| {
            // Cutout geometry (leaves) casts the shadow of its texels only: the cutout test,
            // unless `alphaTest.<program>` says otherwise, as for the gbuffers programs.
            // Translucent and solid-only terrain keep no default test.
            let explicit = self
                .properties
                .get(&format!("alphaTest.{name}"))
                .and_then(|v| crate::AlphaTest::parse(v.trim()));
            let mut inputs = inputs.clone();
            match explicit {
                Some(test) => {
                    inputs.alpha_test = test;
                    if let Some(parts) = &mut inputs.parts {
                        parts.cutout_alpha_test = test;
                    }
                }
                None if inputs.parts.is_some() => {
                    if let Some(parts) = &mut inputs.parts {
                        parts.cutout_alpha_test = parts.cutout_alpha_test.or(shadow_cut);
                    }
                }
                None if !cutout => {}
                None => {
                    inputs.alpha_test = inputs.alpha_test.or(shadow_cut);
                }
            }
            self.geometry = geometry.cloned().map(|mut g| {
                g.inputs.alpha_test = inputs.alpha_test;
                g.inputs.parts = inputs.parts.clone();
                g.inputs.part_clip = inputs.part_clip.clone();
                g.inputs.const_draw_stage = g.inputs.const_draw_stage.or(inputs.const_draw_stage);
                g
            });
            let p = self.load(name.to_string(), Group::Shadow, |v, f| {
                translate_shadow(v, f, &inputs)
            });
            p.map(|mut p| {
                p.blend = blend(self.properties, &p.name).flatten();
                p
            })
        })
    }

    pub(super) fn load_gbuffers(
        &mut self,
        names: &[&str],
        group: Group,
        inputs: &GbuffersInputs,
    ) -> Option<PostProgram> {
        self.load_gbuffers_or(names, group, inputs, None)
    }

    /// `load_gbuffers`, with `numbered` in place of `inputs` for a program whose vertex stage
    /// reads `gl_VertexID`.
    pub(super) fn load_gbuffers_or(
        &mut self,
        names: &[&str],
        group: Group,
        inputs: &GbuffersInputs,
        numbered: Option<&GbuffersInputs>,
    ) -> Option<PostProgram> {
        names.iter().find_map(|name| {
            // `alphaTest.<program>` replaces the geometry's default test (OQ-23).
            let key = self.properties.get(&format!("alphaTest.{name}"));
            let test = key.and_then(|v| crate::AlphaTest::parse(v.trim()));
            self.load(name.to_string(), group, |v, f| {
                let numbered =
                    numbered.filter(|_| crate::translate::uses_name(&v.code, "gl_VertexID"));
                let mut inputs = numbered.unwrap_or(inputs).clone();
                if let Some(test) = test {
                    inputs.alpha_test = test;
                    // One program's solid and cutout parts in one pass: both, as in two.
                    if let Some(parts) = &mut inputs.parts {
                        parts.cutout_alpha_test = test;
                    }
                }
                translate_gbuffers(v, f, Target::Buffers, &inputs)
            })
        })
    }

    /// The pack has both stages of the program `name` in this folder, and doesn't turn it off
    /// (`program.<name>.enabled`), as `load` reads them.
    pub(super) fn has(&self, name: &str) -> bool {
        ["vsh", "fsh"].iter().all(|ext| match self.folder {
            "" => self.pack.exists(&format!("{name}.{ext}")),
            f => self.pack.exists(&format!("{f}/{name}.{ext}")),
        }) && enabled(
            self.properties,
            self.folder,
            name,
            &self.options,
            &self.switches,
        )
    }

    /// The program `name` translated by `translate`, or `None` when it is missing, disabled or
    /// fails (with a note).
    pub(super) fn load(
        &mut self,
        name: String,
        group: Group,
        translate: impl FnOnce(&Preprocessed, &Preprocessed) -> Result<Program, Vec<crate::Error>>,
    ) -> Option<PostProgram> {
        let path = |ext: &str| match self.folder {
            "" => format!("{name}.{ext}"),
            f => format!("{f}/{name}.{ext}"),
        };
        let (vsh, fsh) = (path("vsh"), path("fsh"));
        if group == Group::Setup || !self.pack.exists(&fsh) || !self.pack.exists(&vsh) {
            let on = enabled(
                self.properties,
                self.folder,
                &name,
                &self.options,
                &self.switches,
            );
            // A program of compute stages only (`.csh` without `.vsh` and `.fsh`).
            let composite = matches!(
                group,
                Group::Setup
                    | Group::Begin
                    | Group::Prepare
                    | Group::Deferred
                    | Group::Composite
                    | Group::ShadowComp
            );
            if !on || !composite {
                return None;
            }
            let compute = self.compute(&name);
            return (!compute.is_empty()).then(|| PostProgram {
                buffer_blends: buffer_blends(self.properties, &name),
                flips: flips(self.properties, &name),
                name,
                group,
                program: None,
                buffers: Vec::new(),
                blend: None,
                vanilla_sky_blends: false,
                vanilla_translucent_parts: false,
                mipmaps: 0,
                compute,
                geometry_triangles: 0,
                scale: FULL,
            });
        }
        if !enabled(
            self.properties,
            self.folder,
            &name,
            &self.options,
            &self.switches,
        ) {
            return None;
        }
        let tessellated = self.pack.exists(&path("tcs")) || self.pack.exists(&path("tes"));
        if tessellated {
            self.post.notes.push(format!(
                "{name}: uses a tessellation stage (unsupported); skipped"
            ));
            return None;
        }
        if self.pack.exists(&path("gsh")) {
            let Some(inputs) = self.geometry.clone() else {
                self.post.notes.push(format!(
                    "{name}: uses a geometry stage (supported for the shadow pass's terrain and entities only); skipped"
                ));
                return None;
            };
            return self.load_geometry(name.clone(), group, &vsh, &path("gsh"), &fsh, &inputs);
        }
        let vertex = self.preprocess(&vsh);
        let fragment = self.preprocess(&fsh);
        let notes = &mut self.post.notes;
        let problems: Vec<String> = [&vertex, &fragment]
            .iter()
            .flat_map(|pp| diagnostics(pp))
            .collect();
        if !problems.is_empty() {
            notes.extend(problems);
            notes.push(format!("{name}: skipped"));
            return None;
        }
        notes.extend([&vertex, &fragment].iter().flat_map(|pp| warnings(pp)));
        let program = translated(translate(&vertex, &fragment), notes, &name)?;
        append_notes(notes, &program.notes);
        if !(self.skip_shadow_config && group == Group::Shadow && name == "shadow") {
            self.post.config.read_vertex(&vertex);
            self.post.config.read(&fragment);
        }
        let mut buffers =
            config::draw_buffers(&fragment).unwrap_or_else(|| default_draw_buffers(group.shadow()));
        if group.shadow() {
            // Output n writes shadowcolor n (6.3); `shadow_buffers` says how many there are.
            let kept = buffers
                .iter()
                .position(|&b| b as usize >= self.shadow_buffers(&fragment))
                .unwrap_or(buffers.len());
            buffers.truncate(kept);
        }
        let mipmaps = match group {
            Group::Gbuffers | Group::Translucent | Group::Shadow | Group::ShadowComp => 0,
            _ => {
                let mut own = Config::default();
                own.read(&fragment);
                (own.buffers.iter().enumerate())
                    .filter(|b| b.1.mipmap)
                    .fold(0, |m, (i, _)| m | 1 << i)
            }
        };
        let compute = match group {
            Group::Setup
            | Group::Begin
            | Group::Prepare
            | Group::Deferred
            | Group::Composite
            | Group::Final
            | Group::ShadowComp => self.compute(&name),
            _ => Vec::new(),
        };
        Some(PostProgram {
            mipmaps,
            compute,
            ..self.draw_program(name, group, program, buffers)
        })
    }

    fn config_stages(&self, name: &str) -> Option<(String, String)> {
        let path = |ext: &str| match self.folder {
            "" => format!("{name}.{ext}"),
            f => format!("{f}/{name}.{ext}"),
        };
        let (vsh, fsh) = (path("vsh"), path("fsh"));
        let on = enabled(
            self.properties,
            self.folder,
            name,
            &self.options,
            &self.switches,
        );
        (on && self.pack.exists(&fsh) && self.pack.exists(&vsh)).then_some((vsh, fsh))
    }

    /// Reads the full vertex and fragment configuration of program `name` without compiling it,
    /// matching [`Self::load`]'s configuration reads when `name` is present and enabled.
    fn read_program_config(&mut self, name: &str) {
        let Some((vsh, fsh)) = self.config_stages(name) else {
            return;
        };
        let vertex = self.preprocess(&vsh);
        let fragment = self.preprocess(&fsh);
        self.post.config.read_vertex(&vertex);
        self.post.config.read(&fragment);
    }

    /// Reads the colortex formats of program `name` without loading it, when it is there and
    /// enabled: those of its fragment shader, as [`Self::load`] reads them; with `shadow`, its
    /// shadow settings too.
    fn read_formats(&mut self, name: &str, shadow: bool) {
        let Some((_, fsh)) = self.config_stages(name) else {
            return;
        };
        let fragment = self.preprocess(&fsh);
        if shadow {
            self.post.config.read_formats_and_shadow(&fragment);
        } else {
            self.post.config.read_formats(&fragment);
        }
    }

    /// Stage file `path` through the preprocessor; the pack's images declared without a format
    /// (GLSL lets a write-only image omit it) get the one `image.*` gives them.
    fn preprocess(&self, path: &str) -> Preprocessed {
        let mut pp = preprocess(self.pack, path, self.macros);
        if self.post.images.is_empty() || !pp.code.contains("image") {
            return pp;
        }
        let source: Vec<&str> = pp.code.split('\n').collect();
        let lines: Vec<String> = source
            .iter()
            .enumerate()
            .map(|(n, &line)| {
                // A qualifier on the line before (`layout(r32ui)` then `uniform uimage3D v;`).
                let qualified = line.contains("layout")
                    || source[..n]
                        .iter()
                        .rev()
                        .find(|l| !l.trim().is_empty())
                        .is_some_and(|l| l.trim_start().starts_with("layout") && !l.contains(';'));
                let words: Vec<&str> = line
                    .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .collect();
                let image = self
                    .post
                    .images
                    .iter()
                    .find(|i| words.contains(&i.name.as_str()));
                match image {
                    Some(i)
                        if words.contains(&"uniform")
                            && !qualified
                            && words.iter().any(|w| {
                                ["image1D", "image2D", "image3D"]
                                    .iter()
                                    .any(|d| w.ends_with(d))
                            }) =>
                    {
                        format!("layout({}) {line}", i.qualifier)
                    }
                    _ => line.to_owned(),
                }
            })
            .collect();
        pp.code = lines.join("\n");
        pp
    }

    /// A program with a geometry stage, folded into its vertex stage.
    fn load_geometry(
        &mut self,
        name: String,
        group: Group,
        vsh: &str,
        gsh: &str,
        fsh: &str,
        inputs: &crate::GeometryInputs,
    ) -> Option<PostProgram> {
        let stages = [vsh, gsh, fsh].map(|p| self.preprocess(p));
        let notes = &mut self.post.notes;
        let problems: Vec<String> = stages.iter().flat_map(diagnostics).collect();
        if !problems.is_empty() {
            notes.extend(problems);
            notes.push(format!("{name}: skipped"));
            return None;
        }
        let [vertex, geometry, fragment] = &stages;
        let (program, triangles) = translated(
            crate::translate_geometry(vertex, geometry, fragment, inputs),
            notes,
            &name,
        )?;
        append_notes(notes, &program.notes);
        if !(self.skip_shadow_config && group == Group::Shadow && name == "shadow") {
            self.post.config.read_vertex(vertex);
            self.post.config.read(fragment);
        }
        let mut buffers =
            config::draw_buffers(fragment).unwrap_or_else(|| default_draw_buffers(true));
        let kept = buffers
            .iter()
            .position(|&b| b as usize >= self.shadow_buffers(fragment))
            .unwrap_or(buffers.len());
        buffers.truncate(kept);
        Some(PostProgram {
            geometry_triangles: triangles,
            ..self.draw_program(name, group, program, buffers)
        })
    }

    /// The shadowcolor buffers a shadow program's outputs can write: all the pack has with a
    /// `RENDERTARGETS` or `DRAWBUFFERS` directive, else shadowcolor0 and 1. Iris 1.11.7 with
    /// `HIGHER_SHADOWCOLOR`: a `shadow` program without a directive leaves shadowcolor2 to 7
    /// alone, one with `RENDERTARGETS: 0,1,2,3,4` writes all five (probe packs of our own).
    fn shadow_buffers(&self, fragment: &Preprocessed) -> usize {
        match config::draw_buffers(fragment) {
            Some(_) => self.post.shadow_colors,
            None => 2,
        }
    }

    /// The compute programs of composite-style program `name` that are on and translate.
    fn compute(&mut self, name: &str) -> Vec<(String, ComputeProgram)> {
        let mut out = Vec::new();
        let names =
            std::iter::once(name.to_owned()).chain(('a'..='z').map(|c| format!("{name}_{c}")));
        for name in names {
            let path = match self.folder {
                "" => format!("{name}.csh"),
                f => format!("{f}/{name}.csh"),
            };
            if !self.pack.exists(&path)
                || !enabled(
                    self.properties,
                    self.folder,
                    &name,
                    &self.options,
                    &self.switches,
                )
            {
                continue;
            }
            let indirect = match self.properties.get(&format!("indirect.{name}")) {
                Some(value) => match IndirectDispatch::parse(&self.options.expand(value)) {
                    Some(request) => Some(request),
                    None => {
                        self.post.notes.push(format!(
                            "{name}: skipped: invalid indirect request; expected SSBO index 0–8 \
                             and a four-byte-aligned byte offset"
                        ));
                        continue;
                    }
                },
                None => None,
            };
            let pp = self.preprocess(&path);
            let problems = diagnostics(&pp);
            let notes = &mut self.post.notes;
            if !problems.is_empty() {
                notes.extend(problems);
                notes.push(format!("{name}: skipped"));
                continue;
            }
            let result = crate::translate::translate_compute_dispatch(&pp, indirect);
            if let Some(program) = translated(result, notes, &name) {
                append_notes(notes, &program.notes);
                out.push((name, program));
            }
        }
        out
    }
}

/// The buffers a program writes without `RENDERTARGETS` or `DRAWBUFFERS`: only buffer 0, except
/// in the shadow pass's own programs, where outputs 0 and 1 write shadowcolor0 and shadowcolor1.
/// Measured in Iris 1.11.7 with probe packs: a `gbuffers_terrain`, `begin`, `prepare`, `deferred`
/// or `composite` program that writes `gl_FragData[1..]` or `layout(location = n)` leaves those
/// buffers untouched, while the second output of `shadow` and `shadowcomp` lands in shadowcolor1.
fn default_draw_buffers(shadow: bool) -> Vec<u32> {
    if shadow { (0..8).collect() } else { vec![0] }
}

fn diagnostics(pp: &Preprocessed) -> Vec<String> {
    located(pp, &pp.diagnostics)
}

/// `pp`'s warnings (conditions read as false, unbalanced conditionals), located.
fn warnings(pp: &Preprocessed) -> Vec<String> {
    located(pp, &pp.warnings)
}

fn located(pp: &Preprocessed, list: &[crate::preprocess::Diagnostic]) -> Vec<String> {
    list.iter()
        .map(|d| {
            let file = pp
                .files
                .get(d.origin.file as usize)
                .map_or("?", String::as_str);
            format!("{file}:{}: {}", d.origin.line, d.message)
        })
        .collect()
}
