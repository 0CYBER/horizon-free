# Drawing an entity type with your own renderer

You can draw content-defined thrown entities and living entity types (mobs, vanilla's or a content
mod's) with your own renderer. This is the counterpart of
NeoForge 26.3's `EntityRenderersEvent.RegisterRenderers` (`registerEntityRenderer`): the mod
registers one renderer per entity type at start, and the game hands each entity of that type in
view to it, once a frame. Native and wasm mods register and draw the same way.

## Write the renderer

A renderer implements `EntityRenderer`. Its `submit` gets the entity's frame and a draw context, the
same one a block entity or mob submit hook draws with (`quad`, `cube`, `block`, `item`,
`model_part`, `push`, `pop`, `translate`, `rotate_about`, `scale`):

```rust,ignore
use mod_api::*;
use std::sync::Arc;

struct Bolt;
impl EntityRenderer for Bolt {
    fn submit(
        &self,
        entity: &EntityRenderState,
        draw: &mut dyn BlockEntityDrawContext,
    ) -> Result<(), String> {
        // The pose starts at the entity, not turned: face the way it flies.
        draw.rotate_about([0.0, 1.0, 0.0], -entity.yaw, [0.0; 3]);
        draw.rotate_about([1.0, 0.0, 0.0], entity.pitch, [0.0; 3]);
        let face = Some(CubeFace::new("example:entity/bolt"));
        draw.cube([-1.0, -1.0, -4.0], [1.0, 1.0, 4.0], [face; 6], 0xFFFFFF);
        Ok(())
    }
}
```

| `EntityRenderState` | Meaning |
| --- | --- |
| `id` | The entity's network id, as mod messages name it. |
| `partial` | The frame's partial tick, 0 to 1. |
| `age` | Ticks lived plus the partial tick (`ageInTicks`). |
| `yaw`, `pitch` | The way it faces, in degrees, interpolated to the frame (0 is south, positive pitch looks down). |
| `living` | A living entity's own frame (`LivingRenderState`, below); none for any other entity. |

`draw.entity_transform()` gives the entity's pose beside the state while an entity is drawn
(`None` in a block entity's own draw): its current and previous `position` (its feet, or an item
frame's centre), `rotation` (`[yaw, pitch]` in degrees), and `previous_rotation` (`None` for a kind
that stores no previous rotation, such as an experience orb or primed TNT). `position_at(partial)`
and `rotation_at(partial)` resample it at any partial tick (yaw takes the short way round); at
`draw.partial()` they are where the pose stack starts and the state's `yaw`/`pitch`. Poses are
stored per server tick and interpolated between them by the partial tick, so a custom entity
moving at the server tick rate renders smoothly at the frame rate with no pose history of your
own -- read it to place passengers, mounted blocks or a camera. There is no client prediction or
reconciliation for custom entities: the server's pose is authoritative. Vanilla display entities
keep their own per-entity interpolation duration (`DisplayRef`); other entities have none.

The pose stack starts at the entity's interpolated position, in blocks, and is not turned. `draw`
also has the partial tick, the game time and the entity's light. What `submit` draws replaces the
type's own drawing; the glowing outline draws around it. Every entity of the type shares the
one renderer, so keep per-entity values out of it: read them from the state. A renderer has no
`Host`; one that needs the world reads it in a hook and keeps what it read. A frame is drawn afresh,
so `draw.keep()` does nothing here.

### A living entity's frame

A living entity's state has `living: Some(LivingRenderState)`, NeoForge's `LivingEntityRenderState`
under the same names. Angles are in degrees, interpolated to the frame.

| `LivingRenderState` | Meaning |
| --- | --- |
| `body_rot` | The way the body faces (0 is south, 90 west). |
| `y_rot`, `x_rot` | The head's turn from the body and its pitch (both flipped when `is_upside_down`). |
| `death_time` | Ticks since it died plus the partial tick; 0 while alive. |
| `walk_animation_pos`, `walk_animation_speed` | The walk cycle: how far the legs have swung, and how fast (0 to 1); 0 riding or dead. |
| `scale`, `age_scale` | Its `minecraft:scale`, and 0.5 for a baby (else 1). |
| `is_upside_down`, `is_baby`, `is_in_water`, `has_red_overlay` | Named Dinnerbone or Grumm; a baby; in water; hurt or dying. |
| `pose` | Its stance (`Pose::Standing`, `Pose::Sleeping`, `Pose::Crouching`...). |
| `bed_orientation` | The way the bed it sleeps in faces, while it sleeps in one. |

A living renderer replaces the type's whole renderer: its model and its vanilla layers (armour, held
items, a worn head), as a NeoForge `LivingEntityRenderer` does. Vanilla's turn, scale and death
tip-over aren't applied for it: the pose stack starts at the feet, not turned, so the renderer turns by
`body_rot` and scales by `scale` itself. Around it the entity keeps everything else:
`render_living_pre` (a cancel skips the renderer), the layers mods added to the type, with no posed
parts ([entity layers](entity-layers.md)), `render_living_post`, and the frame's later passes (name
tag, leash, flames, shadow), in the order the type's own model has ([model drawing](model-drawing.md)).

### Posing a nested part

Use `ModelPart::get_part_mut` with a slash-separated path to pose a bone in your own
model tree. The full path distinguishes parts with the same name under different parents.
Reset the tree before posing each entity so changes from one draw don't carry into the next.

```rust,ignore
// Pose a copy of the baked tree for this entity's frame.
let mut model = baked_model.clone();
model.reset_all_poses();
if let Some(tip) = model.get_part_mut("body/front_left_leg/tip") {
    tip.x_rot += bend_radians;
}
draw.model_part(&model, "example:entity/guard", 0xFFFFFF);
```

For a [kept model](model-drawing.md#models-the-game-keeps), resolve the same path
with `ModelPart::part_index` and send a `PartOverride` for that index instead of
sending the posed tree.

### Flashing red when hurt

Read `has_red_overlay` in each `submit` to follow vanilla's hurt and death timing. Pass it to
the draw for the body, whether you send a `ModelPart` tree or draw a
[kept model](model-drawing.md#models-the-game-keeps) by handle.

```rust,ignore
// In EntityRenderer::submit, after posing the model.
let hurt = entity.living.is_some_and(|living| living.has_red_overlay);
let sprite = "example:entity/guard";
if let Some(model) = self.kept {
    draw.kept_model_with_hurt_overlay(model, &[], sprite, 0xFFFFFF, hurt);
} else {
    draw.model_part_with_hurt_overlay(&self.body, sprite, 0xFFFFFF, hurt);
}
```

The shader mixes red over the shaded, tinted texture before applying the lightmap and glint.
Even black pixels flash red and transparent holes stay clear. The choice lasts for one draw.
Pass `false` or use `model_part` or `kept_model` to draw normally, for example on a separate
armour layer. Native and Wasm renderers use the same calls.

## Register it

```rust,ignore
fn register_entity_renderers(
    &self,
    _context: &RegistrationContext,
    event: &mut RegisterEntityRenderersEvent<'_>,
) {
    event.renderers.register("example:bolt".into(), Arc::new(Bolt));
}
```

The hook is asked once at start on the client, before resources load. The game keeps the
registrations and resolves each type's renderer on every resource load, the first one and every
reload (F3+T, a resource pack change), so a frame dispatches by slot, with no lookup by name and no
scan over the mods.

- A later registration for a type wins, including for vanilla types. If it replaces a renderer from
  another known mod, the startup log names the entity type and both mods. Registering twice from
  the same mod does not warn.
- A type the game does not know is logged with its id and left out; nothing panics.
- `submit` returns `Ok(())` to keep what it drew. A renderer that returns an `Err`, panics, or (in a
  wasm mod) has its call refused or trapped is logged once and asked no more until the next resource
  load (a reload resolves it again); what it drew that frame is dropped, and until then its type draws
  as it would without one.

## What draws through registered renderers

Registered renderers draw two routes:

- content-defined thrown types: a `data/<id>/horizon/entity_type/<name>.json` using the
  `minecraft:snowball` template ([content mods](../content-mods.md)) draws the renderer's geometry
  instead of its flying item. Without a renderer, it draws its item;
- living types drawn as mobs, vanilla's (`minecraft:zombie`) and the content mods' living types: the
  renderer draws instead of the model and its vanilla layers.

Registrations for other known entity families, including boats, displays, vanilla projectiles, the
player (whose model goes by its skin), the armour stand and the ender dragon (which draw through
routes of their own), are retained without changing their drawing.

To draw over a living renderer instead of replacing it, add a layer
([entity layers](entity-layers.md)).

To draw an entity of any type in a screen, through its renderer, see [entities in screens](entities-in-screens.md).

## Hiding an entity, or drawing beside it

To leave the game's drawing alone and only hide an entity or add to it, listen to the pair of hooks around it
instead of registering a renderer. Mobs, players and armour stands have `render_living_pre` and `render_living_post`.
Everything that isn't living (dropped items, experience orbs, projectiles, boats, minecarts, item frames,
paintings, displays, falling blocks, lightning bolts, leash knots, a mod's own general entity types and the rest) has
`render_non_living_pre` and `render_non_living_post`. The ender dragon has neither pair yet. Area
effect clouds, interactions and markers draw nothing, so they aren't asked about.

```rust,ignore
fn render_non_living_pre(&self, _: &dyn ClientHost, event: &mut RenderNonLivingPreEvent<'_>) -> Flow {
    match event.kind {
        // Hidden this frame, from this player only: it still ticks, collides and can be picked up.
        "minecraft:item" if self.hide_drops() => Flow::Cancel,
        _ => Flow::Continue,
    }
}

fn render_non_living_post(&self, _: &dyn ClientHost, event: &mut RenderNonLivingPostEvent<'_>) {
    if event.kind == "minecraft:oak_boat" {
        // The pose starts at the boat, not turned: face the way it does.
        event.draw.rotate_about([0.0, 1.0, 0.0], -event.entity.yaw, [0.0; 3]);
        let face = Some(CubeFace::new("example:entity/flag"));
        event.draw.cube([-1.0, 8.0, -1.0], [1.0, 24.0, 1.0], [face; 6], 0xFFFFFF);
    }
}
```

`event.entity` is the `EntityRenderState` above, and `event.draw` the same draw context a renderer has.
Canceling hides all of the entity: also a renderer registered for the type, its flames, shadow, name tag and
leash, and `render_non_living_post` isn't asked. (A mob or player canceled in `render_living_pre` keeps its
flames and shadow.) What you draw glows, is hidden behind blocks and is ray traced as
the entity is. The hooks are asked for each entity the frame draws, thousands of dropped items
included, so compare `event.kind` first. With no listener the game does no work for them.
