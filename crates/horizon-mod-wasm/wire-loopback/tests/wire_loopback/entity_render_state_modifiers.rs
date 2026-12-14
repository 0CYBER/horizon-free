use super::*;
use mod_api::__private::game::RegistrationContextNew;
use mod_api::{
    ClientHost, EntityRef, EntityRenderStateModifier, EntityRenderStateModifierRegistry,
    EntityRenderStateModifiers, EntityRenderStateValues, Hooks, RegistrationContext, Tag,
};

struct Marked;
impl EntityRenderStateModifier for Marked {
    fn modify(
        &self,
        _: &dyn ClientHost,
        entity: EntityRef,
        values: &mut EntityRenderStateValues,
    ) -> Result<(), String> {
        values.set("wire_test:entity", Tag::Int(entity.id() as i32));
        Ok(())
    }
}

fn register(modifiers: &mut dyn EntityRenderStateModifiers) {
    modifiers.register("wire_test:bolt".into(), Arc::new(Marked));
}

struct Native;
#[mod_api::__subscriptions]
impl Hooks for Native {
    fn register_entity_render_state_modifiers(
        &self,
        _: &mod_api::RegistrationContext,
        event: &mut mod_api::RegisterEntityRenderStateModifiersEvent<'_>,
    ) {
        register(event.modifiers);
    }
}

#[test]
fn wire_loopback_entity_render_state_modifiers_register_and_modify_alike_for_native_and_guest_mods() {
    struct Client;
    impl mod_api::Host for Client {}
    mod_api::impl_host_areas!(Client);
    impl mod_api::ServerHost for Client {}
    mod_api::impl_server_host_areas!(Client);
    impl ClientHost for Client {}
    mod_api::impl_client_host_areas!(Client);
    mod_api::__private::initialize().unwrap();
    let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
    let entity = EntityRef::new(mod_api::WorldEpoch::new(1), 7);
    let mut answers = Vec::new();
    for guest in [false, true] {
        let hooks: Box<dyn Hooks> = if guest {
            Box::new(WasmMod {
                group: 0,
                subscribed: &[Some(mod_api::HookId::RegisterEntityRenderStateModifiers)],
                listeners: &[],
                corrupt: false,
            })
        } else {
            Box::new(Native)
        };
        mod_api::testing::with_mods(
            vec![mod_api::ModEntry::new("wire_test", hooks)].into(),
            || {
                let mut registry = EntityRenderStateModifierRegistry::default();
                mod_api::dispatch_register_entity_render_state_modifiers(
                    &RegistrationContext::new(),
                    &mut registry,
                );
                let modifiers = registry.into_modifiers();
                let modifier = &modifiers["wire_test:bolt"][0];
                let mut values = EntityRenderStateValues::default();
                modifier.modify(&Client, entity, &mut values).unwrap();
                answers.push(values.get("wire_test:entity").cloned());
                assert_eq!(modifiers.len(), 1, "guest {guest}");
            },
        );
    }
    assert_eq!(answers, [Some(Tag::Int(7)), Some(Tag::Int(7))]);
}

pub(super) struct EntityRenderStateModifiersHooks;
impl EntityRenderStateModifiersHooks {
    pub(super) fn register_entity_render_state_modifiers(
        &self,
        _: &mod_api::RegistrationContext,
        event: &mut mod_api::RegisterEntityRenderStateModifiersEvent<'_>,
    ) {
        register(event.modifiers);
    }
}
