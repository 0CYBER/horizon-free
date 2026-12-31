//! `/compute` (ComputeCommand): thin `Game` forwarding wrappers over
//! [`horizon_gameplay::commands::compute`].
use super::{Context, Game, R, Target, err};
use serde_json::Value;

/// The loot context parameters of `LootContextSources`.
#[derive(Clone, Copy, Default)]
pub(in crate::game) struct ComputeContext {
    /// `BLOCK_STATE` (`compute block <pos>`).
    pub block: Option<[i32; 3]>,
    /// `TARGET_ENTITY` (`compute entity <target>`).
    pub target: Option<Target>,
}

/// An ArithmeticException's message.
type Arith = horizon_gameplay::commands::compute::Arith;

impl Game<'_> {
    /// A provider argument: its registry id (None when inline) and value.
    pub(in crate::game) fn provider_arg(
        &self,
        ctx: &Context,
        registry: &str,
    ) -> R<(Option<String>, Value)> {
        horizon_gameplay::commands::compute::provider_arg(self, ctx, registry)
    }

    /// The compute context the command's source literal selects.
    pub(in crate::game) fn compute_context(&mut self, ctx: &Context) -> R<ComputeContext> {
        let mut c = ComputeContext::default();
        if ctx.literals.iter().any(|l| l == "block") && ctx.get("computePos").is_some() {
            c.block = Some(self.block_pos_arg(ctx, "computePos")?);
        }
        if ctx.get("computeTarget").is_some() {
            let t = self.entities(ctx, "computeTarget", false)?;
            if t.len() > 1 {
                return Err(err("argument.entity.toomany", &[]));
            }
            c.target = t.first().copied();
        }
        Ok(c)
    }

    /// `ComputeCommand.computeAsInt` / `computeAsFloat`.
    pub(super) fn cmd_compute(&mut self, ctx: &Context) -> R<i32> {
        horizon_gameplay::commands::compute::compute(self, ctx)
    }

    /// `ContextIntProvider.getIntUnsafe`.
    pub(in crate::game) fn provider_int(
        &mut self,
        v: &Value,
        c: &ComputeContext,
        depth: u32,
    ) -> Result<i32, Arith> {
        horizon_gameplay::commands::compute::provider_int(self, v, c.block, depth)
    }

    /// `ContextFloatProvider.getFloatUnsafe`.
    pub(in crate::game) fn provider_float(
        &mut self,
        v: &Value,
        c: &ComputeContext,
        depth: u32,
    ) -> Result<f32, Arith> {
        horizon_gameplay::commands::compute::provider_float(self, v, c.block, depth)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "daily"]
    fn published_predicates_and_nested_provider_shorthand_evaluate() {
        use crate::game::*;
        use horizon_assets::resource_source::{ResourceRoot, ResourceSource};
        use serde_json::json;
        use std::{path::PathBuf, sync::Arc, time::Instant};

        let root = PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES")
                .expect("set HORIZON_TEST_RESOURCES to prepared resources"),
        );
        let settings = Settings::default();
        let mut loaded = load_resources(
            ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            Instant::now(),
            false,
            execution_role::ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let fixture = std::env::current_dir()
            .unwrap()
            .join("compute-owner-providers");
        for (registry, value) in [
            ("context_int_provider", json!(17)),
            ("context_float_provider", json!(2.5)),
        ] {
            let dir = fixture.join("data/minecraft").join(registry).join("nested");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("value.json"), value.to_string()).unwrap();
        }
        Arc::get_mut(&mut loaded.resources)
            .unwrap()
            .rest
            .get_mut()
            .unwrap()
            .providers = horizon_client::providers::Providers::load(&fixture);
        std::fs::remove_dir_all(&fixture).unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.execution_role = execution_role::ExecutionRole::IntegratedServer;
        let mut game = Game::new(
            &loaded.resources,
            loaded.pack,
            loaded.gui.unwrap(),
            options,
            settings,
            Audio::silent(&ResourceSource::directory(root)),
            None,
        )
        .unwrap();
        game.fns.store.predicates.insert(
            "minecraft:nested/true".into(),
            json!({"condition": "minecraft:all_of", "terms": []}),
        );
        let context = ComputeContext::default();
        for id in ["nested/value", "minecraft:nested/value"] {
            assert_eq!(
                game.provider_int(
                    &json!({"type": "minecraft:add", "inputs": [id, 3]}),
                    &context,
                    0
                ),
                Ok(20),
            );
            assert_eq!(
                game.provider_float(
                    &json!({"type": "minecraft:add", "inputs": [id, 0.5]}),
                    &context,
                    0
                ),
                Ok(3.0),
            );
        }
        // A predicate that refers to itself is false, not an endless recursion.
        game.fns.store.predicates.insert(
            "minecraft:itself".into(),
            json!({"condition": "minecraft:any_of", "terms": ["minecraft:itself", "minecraft:itself"]}),
        );
        assert_eq!(
            game.provider_int(
                &json!({
                    "type": "minecraft:conditional", "condition": "minecraft:itself",
                    "on_true": 1, "on_false": -1
                }),
                &context,
                0,
            ),
            Ok(-1),
        );
        for predicate in ["nested/true", "minecraft:nested/true"] {
            assert_eq!(
                game.provider_int(
                    &json!({
                        "type": "minecraft:conditional", "condition": predicate,
                        "on_true": "nested/value", "on_false": -1
                    }),
                    &context,
                    0,
                ),
                Ok(17),
            );
            assert_eq!(
                game.provider_float(
                    &json!({
                        "type": "minecraft:number_dispatcher",
                        "cases": [{"condition": predicate, "value": "nested/value"}],
                        "default": -1
                    }),
                    &context,
                    0,
                ),
                Ok(2.5),
            );
        }
    }
}

#[cfg(test)]
#[path = "compute_condition_tests.rs"]
mod compute_condition_tests;
