//! The `register_entity_render_state_modifiers` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// The per-entity render-state modifiers a mod registers (NeoForge's
    /// `RegisterRenderStateModifiersEvent`): `register(entity_type, modifier)` adds one callback for
    /// the named entity type. The game asks modifiers for each matching entity before rendering
    /// and passes their values to its renderer and layers for that frame. Multiple modifiers run in
    /// mod order, then registration order. Asked once at startup on the client, before resources load.
    #[notes = r#"## Entity render-state modifiers

`Hooks::register_entity_render_state_modifiers` registers callbacks by entity type. A callback reads
current entity data through `ClientHost` and writes mod-owned `Tag` values into `EntityRenderStateValues`.
The values belong to one extracted render state: a renderer and its layers read the same snapshot, and
values are rebuilt each time the entity is prepared for drawing.

```rust,ignore
struct EntityName;
impl EntityRenderStateModifier for EntityName {
    fn modify(
        &self,
        host: &dyn ClientHost,
        entity: EntityRef,
        values: &mut EntityRenderStateValues,
    ) -> Result<(), String> {
        let name = entity.name(host).unwrap_or_default();
        values.set("example:name", Tag::String(name.into()));
        Ok(())
    }
}

fn register_entity_render_state_modifiers(
    &self,
    _context: &RegistrationContext,
    event: &mut RegisterEntityRenderStateModifiersEvent<'_>,
) {
    event.modifiers.register("minecraft:zombie".into(), Arc::new(EntityName));
}
```

Callbacks run on the client thread and may read only through the host and the entity handle they receive.
They cannot change the base render-state fields. An error, panic, refused callback or trapped wasm call rolls
back that callback's values and disables it for the current resource load; other modifiers still run. A
resource reload rebuilds the resolved callback table and enables the callbacks again."#]
    #[hook(
        side = "client",
        contract = "listen",
        context = "registration",
        neoforge = "RegisterRenderStateModifiersEvent"
    )]
    fn register_entity_render_state_modifiers();
}
