//! Resource packs' Polytone post chains (#11486, wiki "Shaders"): vanilla `post_effect` chains a
//! pack runs over the world while their `activation_condition` holds, with uniform blocks from
//! expressions (`expression_uniforms`), the `PolyGlobals` block, and targets of their own
//! (`post_targets`) kept between frames. `post_chain` runs them; this reads what they add.
use crate::environment::Frame;
use crate::post_chain::{Extras, InternalTarget};
use horizon_polytone::expr::Program;
use serde_json::Value as Json;

/// A `polytone/post_chains/<path>.json` or `polytone/post_shaders/<path>.json`.
struct Chain {
    /// The `post_effect` chain it runs.
    effect: String,
    activation: Option<Program>,
    /// Each expression uniform: its block's name and expression.
    uniforms: Vec<(String, Program)>,
}

/// The packs' post chains and targets.
pub struct PolytonePost {
    chains: Vec<Chain>,
    targets: std::collections::BTreeMap<String, InternalTarget>,
    configs: horizon_polytone::pack::Configs,
}

/// What `PolyGlobals` holds (wiki "Extra Shader Uniforms").
#[derive(Clone, Copy, Debug, Default)]
pub struct PolyGlobals {
    /// The world's projection (reverse-Z, as 26.3's and Horizon's are), and its model-view (the
    /// camera's turn).
    pub projection: glam::Mat4,
    pub model_view: glam::Mat4,
    /// The sun's angle in radians, 0 at the horizon.
    pub sun_angle: f32,
    /// The time of day in ticks (0 to 24000), and the game ticks this frame advanced.
    pub day_time: f32,
    pub delta_time: f32,
    /// The player's feet: `PolyPlayerBlockPos`, and `PolyPlayerOffset` as vanilla's
    /// `CameraOffset` is (the block position less the position, so `polyPlayerPos()` is the
    /// block position less the offset).
    pub player: [f64; 3],
}

impl PolyGlobals {
    /// The std140 block: `mat4, mat4, float, float, float, ivec3, vec3`.
    pub fn bytes(&self) -> Vec<u8> {
        let mut out = vec![0; 176];
        self.write_block(&mut out);
        out
    }

    /// Write straight into a frame's zeroed slot, including when there is no post chain.
    pub(crate) fn write_block(&self, out: &mut [u8]) {
        let block = self.player.map(f64::floor);
        let words = out.as_chunks_mut::<4>().0;
        words[..16].copy_from_slice(&self.projection.to_cols_array().map(f32::to_le_bytes));
        words[16..32].copy_from_slice(&self.model_view.to_cols_array().map(f32::to_le_bytes));
        words[32..35].copy_from_slice(
            &[self.sun_angle, self.day_time, self.delta_time].map(f32::to_le_bytes),
        );
        for (i, coord) in block.into_iter().enumerate() {
            words[36 + i] = (coord as i32).to_le_bytes();
            words[40 + i] = ((coord - self.player[i]) as f32).to_le_bytes();
        }
    }
}

fn is_ignored(json: &Json) -> bool {
    json.get("polytone_ignore").and_then(Json::as_bool) == Some(true)
}

fn effect_id(json: &Json) -> Option<String> {
    let raw = ["post_chain", "post_effect", "shader"]
        .into_iter()
        .find_map(|key| {
            json.get(key)
                .and_then(Json::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })?;
    Some(if raw.contains(':') {
        raw.to_owned()
    } else {
        format!("minecraft:{raw}")
    })
}

/// Every non-ignored `.json` under `assets/<namespace>/polytone/<kind>`, by its implicit id.
fn files(
    root: &horizon_assets::resource_source::ResourceSource,
    kind: &str,
) -> Vec<(String, Json)> {
    let mut out = Vec::new();
    for relative in root.list_under("assets", &[&format!("polytone/{kind}")]) {
        let Some(id) = horizon_polytone::implicit_id(&relative, kind) else {
            continue;
        };
        match root
            .read_to_string(&relative)
            .ok()
            .and_then(|s| serde_json::from_str::<Json>(&s).ok())
        {
            Some(json) if is_ignored(&json) => {}
            Some(json) => out.push((id, json)),
            None => log::warn!("{relative}: invalid post configuration"),
        }
    }
    out
}

fn compile(where_: &str, src: &Json) -> Option<Program> {
    let text = match src {
        Json::String(s) => s.clone(),
        Json::Number(n) => n.to_string(),
        Json::Bool(b) => b.to_string(),
        _ => return None,
    };
    match Program::compile(&text) {
        Ok(p) => Some(p),
        Err(e) => {
            log::warn!("{where_}: {e}");
            None
        }
    }
}

impl PolytonePost {
    /// The post chains and targets of the packs merged at `root`; `None` without chains.
    pub fn read(
        root: &horizon_assets::resource_source::ResourceSource,
        configs: horizon_polytone::pack::Configs,
    ) -> Option<Self> {
        let mut chain_files = std::collections::BTreeMap::new();
        // `post_chains` wins on the same implicit id when a pack ships both paths.
        for kind in ["post_shaders", "post_chains"] {
            for (id, json) in files(root, kind) {
                chain_files.insert(id, json);
            }
        }
        let chains: Vec<Chain> = chain_files
            .into_iter()
            .filter_map(|(id, json)| {
                let effect = effect_id(&json)?;
                let activation = json
                    .get("activation_condition")
                    .and_then(|c| compile(&id, c));
                let uniforms = json["expression_uniforms"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .filter_map(|(name, src)| Some((name.clone(), compile(&id, src)?)))
                    .collect();
                Some(Chain {
                    effect,
                    activation,
                    uniforms,
                })
            })
            .collect();
        if chains.is_empty() {
            return None;
        }
        let targets = files(root, "post_targets")
            .into_iter()
            .map(|(id, json)| {
                let size = |key: &str| json[key].as_u64().filter(|n| *n > 0).map(|n| n as u32);
                let target = InternalTarget {
                    width: size("width"),
                    height: size("height"),
                    persistent: true,
                    clear: [0.0; 4],
                };
                (id, target)
            })
            .collect();
        Some(Self {
            chains,
            targets,
            configs,
        })
    }

    /// The chains to run this frame (those whose condition holds), and what they add.
    pub fn frame(&self, frame: &Frame, globals: &PolyGlobals) -> (Vec<String>, Extras) {
        let mut effects = Vec::new();
        let mut extras = Extras {
            targets: self.targets.clone(),
            ..Extras::default()
        };
        extras
            .blocks
            .insert("PolyGlobals".to_owned(), globals.bytes());
        for chain in &self.chains {
            let on = chain.activation.as_ref().is_none_or(|c| {
                crate::environment::eval_frame(c, frame, &self.configs).is_some_and(|v| v.truthy())
            });
            if !on {
                continue;
            }
            for (name, program) in &chain.uniforms {
                let value = crate::environment::eval_frame(program, frame, &self.configs)
                    .map_or(0.0, |v| v.num()) as f32;
                let mut block = value.to_le_bytes().to_vec();
                block.resize(16, 0);
                extras.blocks.insert(name.clone(), block);
            }
            effects.push(chain.effect.clone());
        }
        (effects, extras)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poly_globals_follow_std140() {
        let g = PolyGlobals {
            projection: glam::Mat4::from_diagonal(glam::Vec4::splat(2.0)),
            sun_angle: 1.5,
            day_time: 6000.0,
            delta_time: 0.5,
            player: [10.25, -3.5, 7.0],
            ..Default::default()
        };
        let b = g.bytes();
        let f = |at: usize| f32::from_le_bytes(b[at..at + 4].try_into().unwrap());
        let i = |at: usize| i32::from_le_bytes(b[at..at + 4].try_into().unwrap());
        assert_eq!(b.len(), 176);
        assert_eq!(f(0), 2.0);
        assert_eq!((f(128), f(132), f(136)), (1.5, 6000.0, 0.5));
        // ivec3 at 144, vec3 at 160 (std140 aligns both to 16). The offset is the block position
        // less the position, as vanilla's CameraOffset: the block position less it is the position.
        assert_eq!((i(144), i(148), i(152)), (10, -4, 7));
        assert_eq!((f(160), f(164), f(168)), (-0.25, -0.5, 0.0));
    }

    #[test]
    fn chains_run_while_their_condition_holds_with_their_uniforms() {
        let root =
            std::env::temp_dir().join(format!("horizon-polytone-post-{}", std::process::id()));
        let write = |path: &str, text: &str| {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write(
            "assets/p/polytone/post_chains/glare.json",
            r#"{"activation_condition": "g.rain() < 0.5", "post_chain": "p:glare",
                "expression_uniforms": {"Weather": "1 - g.rain()"}}"#,
        );
        write(
            "assets/p/polytone/post_targets/history.json",
            r#"{"width": 1, "height": 1}"#,
        );
        let post = PolytonePost::read(
            &horizon_assets::resource_source::ResourceSource::directory(root.clone()),
            Default::default(),
        )
        .unwrap();
        let mut frame = Frame {
            rain: 0.25,
            ..Frame::default()
        };
        let (effects, extras) = post.frame(&frame, &PolyGlobals::default());
        assert_eq!(effects, ["p:glare"]);
        // `g.rain` is the mean of rain (0.25) and thunder (0): 0.125.
        assert_eq!(
            f32::from_le_bytes(extras.blocks["Weather"][..4].try_into().unwrap()),
            0.875
        );
        assert!(extras.targets["p:history"].persistent);
        frame.rain = 1.0;
        assert!(post.frame(&frame, &PolyGlobals::default()).0.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    struct TempPack(std::path::PathBuf);

    impl TempPack {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "horizon-polytone-post-{name}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&root);
            Self(root)
        }

        fn write(&self, path: &str, text: &str) {
            let path = self.0.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        fn read(&self) -> Option<PolytonePost> {
            PolytonePost::read(
                &horizon_assets::resource_source::ResourceSource::directory(self.0.clone()),
                Default::default(),
            )
        }
    }

    impl Drop for TempPack {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn loads_from_post_shaders_without_post_chains() {
        let pack = TempPack::new("post-shaders-only");
        pack.write(
            "assets/p/polytone/post_shaders/sub/glare.json",
            r#"{"activation_condition": "g.rain() < 0.5", "post_chain": "p:glare",
                "expression_uniforms": {"Weather": "1 - g.rain()"}}"#,
        );
        let post = pack.read().expect("post_shaders chain should load");
        let mut frame = Frame {
            rain: 0.25,
            ..Frame::default()
        };
        let (effects, extras) = post.frame(&frame, &PolyGlobals::default());
        assert_eq!(effects, ["p:glare"]);
        assert_eq!(
            f32::from_le_bytes(extras.blocks["Weather"][..4].try_into().unwrap()),
            0.875
        );
        frame.rain = 1.0;
        assert!(post.frame(&frame, &PolyGlobals::default()).0.is_empty());
    }

    #[test]
    fn merges_post_chains_and_post_shaders_with_post_chains_precedence() {
        let pack = TempPack::new("both-paths");
        pack.write(
            "assets/p/polytone/post_chains/shared.json",
            r#"{"post_chain": "p:from_chains"}"#,
        );
        pack.write(
            "assets/p/polytone/post_shaders/shared.json",
            r#"{"post_chain": "p:from_shaders"}"#,
        );
        pack.write(
            "assets/p/polytone/post_shaders/extra.json",
            r#"{"post_effect": "p:extra_effect"}"#,
        );
        pack.write(
            "assets/p/polytone/post_shaders/shader_key.json",
            r#"{"shader": "invert"}"#,
        );
        let post = pack.read().expect("merged chains should load");
        let (effects, _) = post.frame(&Frame::default(), &PolyGlobals::default());
        assert_eq!(
            effects,
            ["p:extra_effect", "minecraft:invert", "p:from_chains"]
        );
    }

    #[test]
    fn respects_polytone_ignore_and_default_minecraft_namespace() {
        let ignored_only = TempPack::new("ignored-only");
        ignored_only.write(
            "assets/p/polytone/post_chains/a.json",
            r#"{"polytone_ignore": true, "post_chain": "creeper"}"#,
        );
        ignored_only.write(
            "assets/p/polytone/post_shaders/b.json",
            r#"{"polytone_ignore": true, "post_chain": "invert"}"#,
        );
        assert!(ignored_only.read().is_none());

        let mixed = TempPack::new("ignore-and-ns");
        mixed.write(
            "assets/p/polytone/post_shaders/ignored.json",
            r#"{"polytone_ignore": true, "post_chain": "creeper"}"#,
        );
        mixed.write(
            "assets/p/polytone/post_chains/ignored_chain.json",
            r#"{"polytone_ignore": true, "post_chain": "spider"}"#,
        );
        mixed.write(
            "assets/p/polytone/post_shaders/active.json",
            r#"{"polytone_ignore": false, "post_chain": "blur"}"#,
        );
        mixed.write(
            "assets/p/polytone/post_targets/ignored_target.json",
            r#"{"polytone_ignore": true, "width": 1, "height": 1}"#,
        );
        mixed.write(
            "assets/p/polytone/post_targets/kept_target.json",
            r#"{"width": 2, "height": 2}"#,
        );
        let post = mixed.read().expect("non-ignored chain should load");
        let (effects, extras) = post.frame(&Frame::default(), &PolyGlobals::default());
        assert_eq!(effects, ["minecraft:blur"]);
        assert!(!extras.targets.contains_key("p:ignored_target"));
        assert!(extras.targets.contains_key("p:kept_target"));
    }
}
