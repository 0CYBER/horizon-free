use crate::game::Game;
use horizon_client::command::Context;
use horizon_core::random::RandomSource;
use horizon_gameplay::commands::{
    compute::ComputeHost,
    host::{CommandHost, R},
};
use serde_json::{Map, Value};

impl ComputeHost for Game<'_> {
    fn provider_file(&self, registry: &str, id: &str) -> Option<Value> {
        let id = horizon_client::command::args::normalized(id);
        match registry {
            "minecraft:predicate" => self.fns.store.predicates.get(id.as_ref()),
            _ => self.context_registry(registry)?.get(id.as_ref()),
        }
        .cloned()
    }
    fn block_pos_arg(&self, ctx: &Context, name: &str) -> R<[i32; 3]> {
        Game::block_pos_arg(self, ctx, name)
    }
    fn validate_target_arg(&mut self, ctx: &Context, name: &str) -> R<()> {
        let targets = self.entities(ctx, name, false)?;
        if targets.len() > 1 {
            return Err(self.error("argument.entity.toomany", &[]));
        }
        Ok(())
    }
    fn environment_float(&self, v: &Value) -> f32 {
        horizon_world::loot::number_math::environment_float(
            v,
            Some(&self.hit_place(Some(self.source_position()))),
        )
        .unwrap_or(0.0)
    }
    fn random_next_int_bound(&mut self, bound: i32) -> i32 {
        self.world.random.next_int_bound(bound).unwrap_or(0)
    }
    fn random_next_float(&mut self) -> f32 {
        self.world.random.next_float()
    }
    fn block_matches_condition(&self, p: [i32; 3], o: &Map<String, Value>) -> bool {
        let state = self.world.block(p[0], p[1], p[2]);
        let Some(s) = self.pack.assets.registry.state(state) else {
            return false;
        };
        let name = s.name.to_string();
        let blocks_ok = match o.get("blocks").or_else(|| o.get("block")) {
            Some(Value::String(b)) => match b.strip_prefix('#') {
                Some(tag) => self
                    .res
                    .items()
                    .block_tags
                    .get(tag.trim_start_matches("minecraft:"))
                    .is_some_and(|set| {
                        set.contains(&*name) || set.contains(name.trim_start_matches("minecraft:"))
                    }),
                None => *b == name,
            },
            Some(Value::Array(list)) => list.iter().any(|b| b.as_str() == Some(&name)),
            _ => true,
        };
        let props_ok = o
            .get("state")
            .or_else(|| o.get("properties"))
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .all(|(k, v)| s.properties.get(k).map(String::as_str) == v.as_str());
        blocks_ok && props_ok
    }
    fn fallback_condition_holds(&mut self, cond: &Value) -> bool {
        let source = self.command_source.unwrap_or_else(|| self.player_source());
        let view = source.entity.map(|t| self.command_entity_view(t, cond));
        self.conditions_hold(cond, view.as_ref(), source.pos)
    }
}
