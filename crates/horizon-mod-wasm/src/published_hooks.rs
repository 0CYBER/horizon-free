//! Hooks whose published form needs a different host. A client-only
//! subscription stays client-only, and a loop reader can never lend the
//! server's write services.
use crate::{CallClass, WasmMod, boundary};
use mod_api::{HookId, LivingBreatheEvent, LoopContext, ServerHost, wire::WireError};
use std::sync::Arc;

pub(crate) fn subscriptions(
    owner: &str,
    mut names: mod_api::wire::SubscriptionAnswer,
    revision: u32,
) -> &'static [Option<HookId>] {
    // The guest's own names have already passed the changed-call check.
    if revision < 3 && owner == "ItemPart" {
        for name in &mut names {
            if name == "use_animation" {
                name.push_str("_v1");
            }
        }
    }
    boundary::subscriptions_of(owner, names)
}

/// Read-only services of the loop that asked about this entity's breathing.
struct ServerLoop<'a>(&'a dyn ServerHost);

impl LoopContext for ServerLoop<'_> {
    fn side(&self) -> mod_api::LoopSide {
        mod_api::LoopSide::Server
    }

    fn registry(&self, name: &str) -> Option<Arc<[String]>> {
        Some(
            self.0
                .registry_entries(name)?
                .iter()
                .map(ToString::to_string)
                .collect(),
        )
    }

    fn setting(&self, mod_id: &str, key: &str) -> Option<String> {
        self.0.setting(mod_id, key)
    }

    fn mods(&self) -> mod_api::LoadedMods {
        self.0.mods()
    }

    fn mod_recipe_property_contains(&self, set: &str, item: mod_api::ItemKey) -> bool {
        self.0.mod_recipe_property_contains(set, item)
    }

    fn is_in_tag(&self, item: mod_api::ItemKey, tag: mod_api::TagKey) -> Option<bool> {
        self.0.tags().is_in_tag(item, tag)
    }

    fn item_count(&self, tag: mod_api::TagKey) -> Option<usize> {
        Some(self.0.tags().items(tag)?.len())
    }

    fn item_at(&self, tag: mod_api::TagKey, index: usize) -> Option<mod_api::ItemKey> {
        self.0.tags().items(tag)?.get(index).copied()
    }
}

/// Until revision 3 the entity was an id and a borrowed kind. Revision 2
/// added its air snapshot. The reply returns the owned fields in order,
/// including the read-only ones, and can affect only the last three.
pub(crate) fn living_breathe(
    module: &WasmMod,
    id: u32,
    host: &dyn ServerHost,
    event: &mut LivingBreatheEvent,
) {
    let entity = event.entity.entity();
    let Some(backend) = mod_api::backend_of(host) else {
        return;
    };
    let Some(kind) = backend.entity_kind(entity) else {
        return;
    };
    let kind = backend.entity_type_key_id(kind);
    let air = if module.wire_revision() >= 2 {
        let Some((air, max)) = backend
            .entity_air_supply(entity)
            .zip(backend.entity_max_air_supply(entity))
        else {
            return;
        };
        Some([air, max])
    } else {
        None
    };
    let context = ServerLoop(host);
    let mut frame = boundary::Frame::default();
    frame.set_loop_context(&context);
    let reply = module.call(
        CallClass::Hook,
        frame,
        id,
        None,
        |out| {
            out.put(&entity.id());
            out.put(&kind);
            if let Some(air) = air {
                out.put(&air);
            }
            out.put(&event.can_breathe);
            out.put(&event.consume);
            out.put(&event.refill);
        },
        |input| {
            if input.take::<u32>()? != entity.id()
                || (air.is_some() && Some(input.take::<[i32; 2]>()?) != air)
            {
                return Err(WireError::Invalid("changed breathing context"));
            }
            let values = (input.take()?, input.take()?, input.take()?);
            if !input.rest().is_empty() {
                return Err(WireError::Trailing);
            }
            Ok(values)
        },
    );
    if let Some(values) = reply {
        (event.can_breathe, event.consume, event.refill) = values;
    }
}
