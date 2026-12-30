# Drawing resolved models

Register standalone models during `standalone_models`, then resolve their `ModelRef`
through `RenderAssets::model` after resources are published, or resolve any block state
directly with `RenderAssets::block_state_model(BlockStateId)` (weighted alternatives at seed
42, with default block tints baked into the faces). World render hooks receive
`WorldDrawContext`: submit transient copies with `draw_model_instances`, or retain
copies in a group. Each `ModelInstance` supports an `0xAARRGGBB` `color` multiplier across
every face (`with_color`, alpha below `0xFF` draws translucent) and a `hidden_faces` bitmask
(`with_hidden_faces`, bits `0..=5` in down, up, north, south, west, east order). GUI scenes,
mobs and kept/spinning renderers use their CPU routes; groups are a world-drawing facility,
not another renderer.

## Looking up a block state's model keys

A resource pack inspector can show every model the targeted block might draw.
For example, an oak fence with a single east connection has a post and a rotated
side. If a pack gives the side three weighted alternatives, the inspector can
list all three. Native and Wasm client mods can pass the exact `BlockState`
directly, without picking a random variant.

```rust,ignore
fn choices(host: &dyn mod_api::ClientHost, state: mod_api::BlockState)
    -> Result<Vec<mod_api::BakedModelAlternative>, mod_api::ModelError>
{
    host.render_assets().block_state_model_keys(state)
}
```

For a `variants` entry, all alternatives have `part == 0`. For `multipart`, only
matching parts appear, numbered from zero in file order. Each part's alternatives
stay together, in order, even when two have the same `model`, `rotations` (XYZ
quarter turns) and `uv_lock`. Compare `weight` within a single part. A weight of
three makes a choice three times as likely as one with a weight of one.
`choice.key()` gives the corresponding `BakedModelKey::Variant` used by the
native bake visitor below.

A multipart state that matches no parts returns an empty list. An unknown state,
a state without a model binding or a missing selected model returns
`ModelError::UnknownModel` for the whole lookup. You can read the current bake in
`model_baking_completed`, during setup or in the world. A pack being prepared
stays invisible until publication. Refresh saved answers after a successful reload.

## Bake-time standalone forms

`standalone_models` contract version 2 keeps `event.models: &mut Vec<String>` for plain
file ids and adds `event.forms: &mut Vec<StandaloneModelForm>`. Both native and wasm
listeners receive `RegistrationContext`, not a runtime `Host`. Forms are attributed
to the registering mod by dispatch:

```rust,ignore
event.forms.push(StandaloneModelForm::Rotated {
    id: "mymod:shaft_east".into(),
    model: "mymod:block/shaft".into(),
    turns: [0, 1, 0],
    uvlock: true,
});
event.forms.push(StandaloneModelForm::Combined {
    id: "mymod:machine".into(),
    parts: vec!["mymod:block/base".into(), "mymod:block/overlay".into()],
});
```

`turns` are negative quarter-turn counts, modulo four, applied X then Y then Z
about the block centre, exactly as blockstate baking. UV locking uses the inverse
face transformation during baking; rotating a draw pose is not equivalent. For a
Y quarter-turn a north wall becomes east but stays upright either way; a north-pointing
arrow on the top turns east without UV locking and retains its world orientation with it.

Combined parts bake unturned in declaration order, retaining each part's positions,
materials and quad metadata in one `ModelRef`. Their particle is the first available
part particle and model-level ambient occlusion is enabled only if every part enables it.
Dependencies, including parents and loader references, load through the normal model
library; they are not implicitly registered as standalone results. If any dependency
cannot load or bake, no part of that form is published and the warning names the
registering mod, even when the result or source has a different namespace.

Result ids follow the same rule as plain ids: a nonempty namespace and path are
required; they need not equal the registering mod id. Plain ids win duplicate result
ids, then the first successfully baked form wins. Registration runs once, but all
forms rebake from current resources on every successful load. Resolve result ids in
`model_baking_completed`; reload invalidates old handles and failed reloads retain them.
This API bakes quads only, not a mod-defined baked result type.

## Wrapping already baked geometry

Native client mods can implement `modify_baking_result` to inspect or reshape the block and
standalone models of the candidate resource load, including native-loader faces. The hook runs on
the resource loader after rotation and UV lock, before connected textures are derived and before
the renderer receives the catalog. It runs at startup and on every rebake; a later stage can
still fail. For a handle into a successfully published catalog, use `model_baking_completed`.

```rust,ignore
fn modify_baking_result(
    &self,
    _: &mod_api::RegistrationContext,
    event: &mut mod_api::ModifyBakingResultEvent<'_, '_>,
) {
    use mod_api::{BakedModelKey, BakedQuadChange};

    let key = BakedModelKey::Standalone("mymod:block/panel");
    if event.models.model(key).is_none() {
        return;
    }
    event.models.edit_quads(key, |quad| {
        if quad.sprite == "mymod:block/temporary_cover" {
            BakedQuadChange::Remove
        } else {
            BakedQuadChange::Keep
        }
    }).expect("the named panel exists");
}
```

For block models, use `BakedModelKey::Variant` with the model's namespaced identifier, XYZ quarter
turns and UV-lock flag. `visit_block_state` takes a block identifier and its full set of properties
sorted by name; it visits every weighted alternative and each matching multipart part. The
borrowed quads contain positions and sprite-relative UVs in vertex order, sprite ids, culling and
shading metadata. The borrow cannot outlive the hook.

Edits affect the shared bake, not just the state you used to find it. A replacement keeps the
original quad's sprite, tint and lighting; it can change the positions, UVs and cull face. Invalid
replacement geometry leaves the model untouched. Edits are visible to later listeners for that
load and do not accumulate across reloads. This hook does not change item-stack model selection,
add per-position ModelData or call a mod once models are drawing.


## Terrain materials in a block entity

`draw.model(model, tint)` draws a resolved model as an entity model. A block entity, mob or
player submit hook that wants the terrain's own materials calls
`draw.terrain_model(model, options)` instead. That covers a machine's belts, shafts and
casings, cut out and shaded as blocks are:

```rust,ignore
let belt = TerrainUvShift::new("mymod:block/belt", "mymod:block/belt_scroll", [1.0, 0.5], [0.0, scroll]);
let options = TerrainModelOptions::default()
    .with_material(TerrainMaterial::Cutout)
    .with_uv_shift(belt);
draw.terrain_model(self.belt, options)?;
```

- Faces sample the animated block sprites, cull back faces and write colour and depth (opaque
  or sorted translucent). Light is the draw's own, raised by each quad's emission.
- `material`: `Model` keeps each quad's `render_type` (solid, `cutout`, `cutout_mipped` or
  `translucent`, plus `force_translucent` quads in the translucent moving-block material).
  `Solid`, `Cutout` (alpha under 0.1 discarded) and `CutoutMipped` (under 0.5)
  choose one material for all quads. All use the mipmapped moving-block sampler.
- `shade`: `Model` follows each quad's `shade` flag, `Off` turns directional shading off, and
  `Entity` shades every quad by the level's entity light directions. Full-bright light never
  turns shading off.
- `uv_shift` draws faces of exactly one sprite with another, their UVs scaled then moved.
  `uv_shrink_ratio` (`0.0..=1.0`, default `0.0`) pulls UVs towards each face's centre first,
  for a model baked with an older `FaceBakery`'s atlas shrink. The engine never guesses it.
- `tint` (`0xRRGGBB`) multiplies only quads with a tint index.
- `draw.terrain_model_colored(model, options, color)` multiplies every quad by
  `color` (`0xAARRGGBB`) after baked colour and `tint`,
  alpha included. An alpha below `0xFF` draws the model in the sorted translucent moving-block
  material (alpha cutout 0.1, alpha blending, depth writes, min LINEAR / mag NEAREST mipmapped).
- A stale handle returns `TerrainModelError::Model(ModelError)`. If any quad can't be drawn, the result is
  `TerrainModelError::Refused` and nothing is drawn. That covers an unknown render type under
  `Model`, a missing sprite, a pose that flattens the model, a ratio out of range, and a shift
  whose numbers aren't finite, whose sprites are unknown or whose source sprite no face uses.

## Faces lit as text is

What a block entity, mob or player submit hook draws is shaded by the way each face points, as
an entity's model is (`Lighting`'s two level lights): a face towards north or south keeps about
0.74 of its colour, east or west about 0.5, down 0.4, up all of it. An icon drawn in the world,
such as a value box's frame, is drawn instead as vanilla draws text (`RenderTypes.text`): lit by
its light and tint alone, the same from every side. `draw.set_shade(false)` draws so until
`draw.set_shade(true)`:

```rust,ignore
draw.set_shade(false);
draw.quad("mymod:icon/frame", corners, [0.0, 0.0, 16.0, 16.0], 0xFFFFFF);
draw.set_shade(true);
```

- It covers `quad`, `cube`, `block`, `model` and `model_part`. `text` and `fluid_box` are never
  shaded by direction, `terrain_model` has its own `shade` option, and items keep their own lighting.
- `unlit(true)` overrides both shading and light. You can still change either setting while
  unlit. For example, after `set_shade(false)` and `unlit(false)`, faces use the current light
  without directional shading.
- Each call of the hook starts shaded. Kept geometry (`keep`) stays as it was drawn.
- An unshaded `model` is drawn on the CPU, never as a prepared GPU copy, which the shader shades
  by its normals.
- Under a shader pack the faces reach the pack with their unshaded colour and their normal, and
  the pack lights them as it lights the rest of the block entity or mob they are drawn on.

## Persistent groups

- `host.create_group(model, capacity)` reserves up to 16,384 copies of a resolved standalone
  or block-state model (opaque or translucent). Initial drawn length is zero.
- `group.write(host, first, copies)` atomically overwrites a range and extends drawn
  length if needed. Unwritten slots start as white, full-bright identity copies at
  world origin. Invalid coordinates or light, or a range beyond capacity, change nothing.
- `group.set_len(host, len)` changes drawn length without changing reserved capacity.
  Shrinking to zero draws nothing; growing restores retained copies, including hidden
  slots written earlier.
- `group.set_group_transform(host, transform)` sets an identity-by-default row-major
  3×4 affine pose. For each local vertex the composition is exactly
  `world = origin + group_transform * (copy_transform * local)`.
  The world-space f64 origin is not rotated or scaled. Non-finite pose values change nothing.
- `draw.draw_instance_group(group)` draws the live length once per view. Repeated
  submissions in that view are ignored. Culling uses the composed pose.
- `group.destroy(host)` retires the handle and releases capacity and CPU caches.
  Copies already accepted for a view remain drawn; subsequent calls return `Stale`.

Each mod may reserve 65,536 copies across all its groups; a zero-capacity group
reserves one slot. Destroying a group releases that reservation immediately. A view
accepts 16,384 visible copies shared across transient batches, groups and listeners,
and at most 16,384 group submissions. Culled copies do not consume the visible-copy
budget. Refusal is atomic: no prefix of a refused submission draws.

Groups cache converted records on the CPU. Unchanged groups avoid pose, normal and
tint conversion, but cull and stage visible copies each frame. Every visible
GPU-routed copy uploads each frame; groups do not retain a private GPU buffer.
Frequent whole-group pose changes rebuild every live record and can cost more than
uncached transient copies. Shader-pack selection, missing prepared GPU records and
overlays use the same CPU baking path as transient batches, including tint and light.
There is no simulation-tick work.

Only the creating mod can access a group. A foreign handle returns `GroupError::Stale`,
as does a destroyed group, a group after resource reload or world close, or a group
whose mod was disabled. Re-enabling starts without groups: recreate them from the
newly published model handles. Slot reuse never revives an old handle. Native and
wasm use the same ownership, budgets, lifetime and rendering implementation.

## Still fluids in a block entity

A block entity, mob or player submit hook draws a tank's contents with
`draw.fluid_box(&stack, bounds, options)`, where `bounds` is
`[x0, y0, z0, x1, y1, z1]` in blocks under the draw's current pose:

```rust,ignore
let options = FluidBoxOptions::new(false, 4.0 / 1024.0);
draw.fluid_box(&tank.stack, [0.125, 0.0625, 0.125, 0.875, level, 0.875], options)?;
```

- The stack can be `minecraft:water`, `minecraft:lava`, or any fluid with a declared look
  (`data/<mod>/horizon/fluid/<name>.json`). Data components on the stack are ignored.
  `minecraft:empty` and unresolved fluids return `FluidBoxError::UnsupportedFluid`.
- Each face tiles the fluid's animated still sprite once per block, cut at whole-block lines; a
  look with no sprite draws its tint flat. Each tile keeps its place in the sprite. The box is not
  inset. `uv_shrink_ratio` is the sprite's `TextureAtlasSprite.uvShrinkRatio` (`0.0..=1.0`), and
  `render_bottom` adds the bottom face.
- The colour is the fluid's own tint (plain water `0xFF3F76E4`, lava white, or the look's tint
  defaulting to grey `0xFF9A9A9A`), never the biome's water colour. `with_argb` replaces it, alpha
  included. Faces have no directional shading. Sky light is the draw's own, and block light rises
  to the fluid type's `light_level` (lava 15).
- The faces use a material of their own: sorted far to near, alpha blended, culled from behind,
  and depth-writing. They draw with the block entities, before the level's translucent terrain,
  under shader packs too.
- A stack of 0 draws nothing and returns `Ok` without checking `bounds`. Non-finite or reversed
  bounds, bounds beyond 1,048,576 blocks, a box of more than 65,536 tiled quads and a ratio out of range are
  `FluidBoxError::InvalidBox`. Fluids with no declared look or whose sprite is missing from the
  loaded resources return `FluidBoxError::MissingSprite`. A refusal draws nothing.

To reuse the engine's resolved still sprite, tint, and block light level in custom blocks-atlas
fluid geometry (or to scale the fluid's tint alpha for `FluidBoxOptions::with_argb`), query
`host.fluid_look(&stack) -> Option<FluidLook>` on `ClientRenderClientHost`:

```rust,ignore
if let Some(look) = host.fluid_look(&tank.stack) {
    let argb = (look.tint & 0x00FF_FFFF) | (alpha << 24);
    let options = FluidBoxOptions::new(false, 4.0 / 1024.0).with_argb(argb);
    draw.fluid_box(&tank.stack, bounds, options)?;
}
```

`look.sprite` is the stitched blocks-atlas key (`minecraft:` stripped, e.g. `block/water_still`,
`block/lava_still`, `missingno`; mod namespaces kept), ready to pass directly to
`host.texture_sprites(&[&look.sprite])`. Flowing fluid IDs resolve to their source fluid's still
appearance, and stack components do not affect the answer. Cache the result per frame and
invalidate when `host.block_sprites_version()` changes.

For a mod fluid the answer is its declared look alone (`data/<mod>/horizon/fluid/<name>.json`
sprite and tint, light 0): a registered fluid model does not override the sprite here as it does
in the world and item fluid rendering, and a look naming no sprite — or one the atlas lacks —
answers `missingno` at the look's tint. A fluid with no declared look answers `None`.

## A block entity away from its block

A block entity, mob or player submit hook (or `render_hand`) draws a mod's block entity that is not
in the world with `draw.block_entity(state, &entity)`: a block that a player carries, a block in a
mob's hands, a block that moves. `entity` is a `SceneBlockEntity`, its type and saved fields, as a
scene takes it; `state` is the block's state.

```rust,ignore
let state = host.block_state_id("mymod:crate[facing=north]")?;
// the type the mod declared for the block, as placing it makes it
let kind = host.block_states().block_entity_type(state)?;
let mut fields = ModBlockEntityFields::default();
fields.nbt = saved; // the block entity's saved data, as the block was taken up with it
let entity = SceneBlockEntity::new(Identifier::parse(&kind)?, fields);
draw.translate([-0.5; 3]); // the block's corner at the origin: the block is centred
if draw.block_entity(state, &entity) {
    draw.block(state.block(), &[("facing", "north")]); // the block's own model, if it has one
}
```

- The block's part draws a copy of the entity with `block_entity_submit`, as it draws it in the
  world, from the block's lower north-west corner under the current pose. The copy gets this
  frame's partial tick, clocks and light, and this frame's block position. It has no world
  around it, as a scene's block has none.
- `keep` does nothing in the copy, and its `spin` parts are turned to this frame.
- Only the block entity is drawn. Draw the block's model with `draw.block`.
- It answers false, with nothing drawn, for an unknown state, for a block entity that no part
  drew (a vanilla block entity among them), and for a call from inside such a draw: a block
  entity that draws itself stops there.

## A mob posed in the world

A block entity, mob or player submit hook draws a living entity that is not in the level with
`draw.draw_living(&entity, pose)`: the mob in a display cage, a statue, a figure on a stand. A world
hook (`submit_custom_geometry`, `render_level_stage`) draws one with
`draw.draw_living(&entity, &placement)`. `entity` is the `GuiEntity` a screen takes ([which
entity](entities-in-screens.md#which-entity)): a new entity of a type with its data, or an entity
of the client's level.

```rust,ignore
// in `block_entity_submit`: a zombie that turns in its cage
let age = draw.game_time() as f32 % 24_000.0 + draw.partial();
let pose = LivingPose::facing(age * 3.0)
    .looking(age * 3.0 + 20.0, 10.0) // the head's own yaw and pitch
    .walking(age * 0.4, 0.6) // how far the walk has come, and how wide the legs swing
    .aged(age); // what idle movement follows
draw.push();
draw.translate([0.5, 0.1, 0.5]); // its feet
draw.scale([0.4; 3]);
if let Err(refused) = draw.draw_living(&GuiEntity::kind("minecraft:zombie"), Some(pose)) {
    log::debug!("no mob drawn: {refused}");
}
draw.pop();

// in `submit_custom_geometry`: a hologram of an entity of the level, as it moves
let twin = WorldLiving::new([100.5, 70.0, -20.5]).scaled(2.0).lit(LightCoords::FULL_BRIGHT);
draw.draw_living(&GuiEntity::existing(target), &twin)?;
```

- It is drawn as the world draws its type: a mod's renderer or the type's model, what it wears
  and holds, then the layers mods added. It has no name tag, shadow, flames, outline or
  cosmetics, and `render_living_pre`, `render_living_post`, `render_living_tint` and
  `render_worn_equipment` are not asked about it.
- `LivingPose` is the whole of its movement. Yaws are Minecraft's, `0` south. Without a pose an
  entity of the level stands as it does this frame, and a new one stands still facing south.
- Under a block entity's draw it takes the current pose stack, `set_light`, `set_shade` and
  `unlit`. `set_glint` is for the draw's own models: give the mob enchanted armour instead. A draw
  that called `keep` keeps the mob as it stood.
- In the world it takes the level's light at the block of `origin` unless `lit` names another,
  and a shader pack shades it as an entity of its type. One out of view costs no geometry. A view
  draws up to `WORLD_LIVING_LIMIT`.
- The game keeps the 64 entities it made last by type and data, so drawing the same ones every
  frame makes each once. More than that with data of their own are made again each frame.

A refused call draws nothing and says why:

| `LivingDrawError` | When |
|---|---|
| `Entity(cause)` | the entity can't be made or found, by the [cause a screen names](entities-in-screens.md#refusals) |
| `BadPose` | a number is not finite, an age is below `0`, or a scale is not above `0` |
| `Nested` | the call is from inside such an entity, by its renderer or a layer |
| `CapacityExceeded` | the view or the draw is full |

## Before and after a vanilla block entity draws

A client mod can hide or replace a single chest and draw extra geometry on the others.
In `Hooks::register`, attach a `BlockEntityPart` to each block you want to draw.
A part on `minecraft:chest` covers both halves of a double chest, each at its own position.
Register separately for `minecraft:trapped_chest` or for each sign or banner block you need.

```rust,ignore
use mod_api::{
    BlockEntityPart, BlockPart, ClientHost, Flow, Hooks, Registrar, RegistrationContext,
    RenderBlockEntityPostEvent, RenderBlockEntityPreEvent,
};

#[derive(Default)]
struct Chests;
struct Chest;

#[mod_api::horizon_mod]
impl Hooks for Chests {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let chest = r.block_key("minecraft:chest");
        r.block_entity_part_on_block(chest, Chest);
    }
}

#[mod_api::horizon_part]
impl BlockPart for Chest {}

#[mod_api::horizon_part]
impl BlockEntityPart for Chest {
    fn render_block_entity_pre(
        &self, _: &dyn ClientHost, event: &mut RenderBlockEntityPreEvent<'_>,
    ) -> Flow {
        if event.pos == [3, 64, 1] {
            // Draw a replacement with event.draw here, or leave this chest invisible.
            return Flow::Cancel;
        }
        Flow::Continue
    }

    fn render_block_entity_post(
        &self, _: &dyn ClientHost, event: &mut RenderBlockEntityPostEvent<'_>,
    ) {
        // A small marker above the lid, facing south.
        event.draw.quad(
            "block/white_concrete",
            [[0.4, 1.2, 0.5], [0.4, 1.0, 0.5], [0.6, 1.0, 0.5], [0.6, 1.2, 0.5]],
            [0., 0., 16., 16.],
            0x00ffff,
        );
    }
}
```

Both events have the block name, `pos`, the current `BlockState` and an optional `BlockEntityRef`
for reading the live record. The renderer can draw from a state alone, including a ghost block.
Each phase starts with a fresh pose at the lower north-west corner, in blocks, with that position's
light. A canceled pre draw keeps its geometry and skips the stock draw and the post event for that
frame. It leaves the world's data and interactions alone.

The hooks follow the world renderer after its visibility checks. They cover a chest's whole model,
a banner's pole, cloth and patterns, and the text on a sign. They also cover separate draws such
as items on shelves or campfires, a vault's display item, a spawner's mob and a loaded beacon's
beam. The sign board and a bed in 26.4.1 are terrain models. To hide a state's terrain, set
`event.hidden = true` in `block_render_visibility` on a `BlockPart` and call
`refresh_render_visibility` when the answer changes. To hide its block entity too, return
`Flow::Cancel` from `RenderBlockEntityPre` without drawing a replacement.

Selected models are submitted every frame they draw. Their stock geometry stays out of the
section and still-head caches so a mod can change its answer each frame. `draw.keep()` has
no effect here. Cache warmups, inventory previews, nested draws, unloaded distant beams and
debug overlays do not fire these hooks. Use `block_entity_submit` for your own block entities.

## Before and after a living entity draws

Each mob and player in view gets the render hook pair once a frame, NeoForge's
`RenderLivingEvent` and `RenderPlayerEvent`:

1. `render_player_pre(player, who, draw, hidden, canceled)`, for a player only (`who` is its
   profile name and whether it is this window's own);
2. `render_living_pre(entity, draw, hidden, canceled)`, before the entity's model;
3. `render_worn_equipment(entity, equipment)` and `render_living_tint(entity, tint)`, when neither
   pre hook canceled ([below](#a-living-entitys-armour-and-held-items),
   [tint](#tinting-a-mobs-or-players-own-model));
4. the model and its vanilla layers, or in their place the renderer a mod registered for its type
   ([entity renderers](entity-renderers.md)), then the layers mods added to its type
   ([entity layers](entity-layers.md));
5. `render_living_post(entity, parts, draw)`;
6. `render_player_post(player, who, parts, draw)`, for a player only.

The order today: the model and the layers are drawn before the post hooks; the entity's name tag, leash, flames
and shadow are drawn in the frame's later passes, after them. The reference draws the leash and the name tag
before the post (and queues the flames and the shadow after it): tracked in arismoko/horizon#3915. A type with a registered
renderer has the same order, the renderer in the model's place, so it changes with arismoko/horizon#3915 too.

`draw` starts at the entity's feet, turned with its body (+z the way it faces, +x its left, +y up,
in blocks), and keeps what each hook draws. Setting `canceled` in a pre hook skips the entity's own
drawing this frame: its model (or its type's registered renderer), its layers, its name tag, leash and
glowing outline, and the post hooks. Its shadow and its flames while it burns stay, as in NeoForge
(hide the flames with `render_entity_flames_pre`, [below](#hiding-an-entitys-flames)). A mod that draws one entity's model of
its own draws it in `render_living_pre` and cancels; one that draws every entity of a type registers
a renderer for the type instead; one that wants the name tag then draws it itself, or doesn't cancel.
Canceling only `render_living_pre` of a player still asks its `render_player_post`. An entity the
frame culls gets neither hook. The game asks once a frame whether any mod listens to the four (and
to `render_worn_equipment`), and with none builds nothing for them.

An armour stand in view gets `render_living_pre` and `render_living_post` too, with
`entity.kind` `minecraft:armor_stand`, `entity.baby` for a small one and a humanoid's `parts`: a pre hook hides
the parts a mod's gear covers, or cancels the stand's own drawing. `render_worn_equipment` and
`render_living_tint` aren't asked about it yet.

## Models the game keeps

`draw.model_part(&tree, sprite, tint)` sends the whole tree with each call. A native mod pays
little for it, but a wasm mod sends the tree as JSON each time: a humanoid's tree is about
15 KB, and a mob drawn in three texture passes sends it three times a frame. Hand the tree to
the game once instead, and draw it by its handle with the poses of this frame:

```rust,ignore
static BODY_TREE: OnceLock<ModelPart> = OnceLock::new();
static BODY: OnceLock<KeptModel> = OnceLock::new();

fn client_tick_post(&self, host: &mut dyn ClientHost, _: &mut ClientTickPostEvent) {
    if BODY_TREE.get().is_none() {
        let tree = build_body(); // a MeshDefinition baked, or host.bake_layer(..)
        let id = Identifier::parse("mymod:guard_body").unwrap();
        // Keep the source tree whatever keep_model answers, so a refusal (say a tree past
        // the part limit) still leaves something to draw with model_part below.
        let _ = BODY_TREE.set(tree.clone());
        match host.keep_model(&id, &tree) {
            Ok(model) => { let _ = BODY.set(model); }
            Err(e) => log::warn!("keep_model refused: {e}"), // draw with model_part then
        }
    }
}

// In the mob's draw:
if let (Some(model), Some(tree)) = (BODY.get(), BODY_TREE.get()) {
    let parts = [
        PartOverride::new(tree.part_index("head").unwrap(), head_pose, true),
        PartOverride::new(tree.part_index("body/quiver").unwrap(), PartPose::ZERO, has_bow),
    ];
    draw.kept_model(*model, &parts, "entity/villager/villager", 0xFFFFFF);
    draw.kept_model(*model, &parts, "mymod:entity/guard/clothing", 0xFFFFFF);
} else if let Some(tree) = BODY_TREE.get() {
    // Apply the same frame to a copy so the next draw starts from the original pose.
    let mut posed = tree.clone();
    let head = posed.get_child_mut("head").unwrap();
    head.load_pose(head_pose);
    head.visible = true;
    let quiver = posed.get_child_mut("body").unwrap().get_child_mut("quiver").unwrap();
    quiver.load_pose(PartPose::ZERO);
    quiver.visible = has_bow;
    draw.model_part(&posed, "entity/villager/villager", 0xFFFFFF);
    draw.model_part(&posed, "mymod:entity/guard/clothing", 0xFFFFFF);
}
```

- `host.keep_model(id, &tree)` keeps a copy of the tree under `id`, in a namespace of the mod
  (not `minecraft`). It keeps each part's pose at that moment, `visible`, `skip_draw`, the faces
  and the children. The same id again replaces the tree and answers the same handle;
  `host.free_model(id)` frees it, and its handle draws nothing from then on. A handle is never
  given to another tree. Keep from a hook with a client host, such as `client_tick_post`.
- `draw.kept_model(model, parts, sprite, tint)` draws exactly what `model_part` draws for the
  same tree: the same faces, sprite, tint, glint, light and pose. Each `PartOverride`
  gives one part a pose (as `load_pose` sets it) and whether it shows, for this draw only; a part
  that does not show hides the parts under it. Parts not listed draw as kept. A part's index is
  `tree.part_index("body/arm")`: the root is 0, then each part depth first in the order of
  `children()`, so read it from the same tree you kept.
- Limits: `KEPT_MODEL_MAX_PARTS` (256) parts and `KEPT_MODEL_MAX_POLYGONS` (8192) faces a tree;
  `KEPT_MODEL_MOD_MODELS` (256) trees and `KEPT_MODEL_MOD_POLYGONS` (65 536) faces a mod.
  `keep_model` refuses with `KeptModelError` (`NotOwned`, `TooManyParts`, `TooManyPolygons`,
  `NotFinite`, `OverBudget`) and keeps nothing; `free_model` with `NotOwned` or `Unknown`. A draw
  answers false and draws nothing for an unknown handle or sprite, an index not below
  `model.parts`, more than 256 overrides, or a pose that is not finite. Keeping the same id
  again replaces the tree under the same handle, so an earlier `KeptModel` can carry a stale
  part count: draw with the handle the latest `keep_model` answered.
- A `ModelPart` crosses to the game as JSON nested at most 32 containers deep, which about a
  dozen joints in a chain reach (a wasm mod's `keep_model` then faults, which stops the mod;
  it does not answer an error). For such a rig use
  `host.keep_model_parts(id, &KeptModelPart::from_tree(&tree))`: the same tree as a flat list,
  each part naming its parent, with the same `part_index` numbers in a `PartOverride`. You can
  also build the list yourself (`KeptModelPart::new(parent, pose, polygons)`): the first part
  is the root, every other part's parent comes before it, and an override's index is the
  part's place in your list. It refuses with `KeptModelPartsError` (`BadParent`, or `Kept`
  with a `KeptModelError`).
- Lifetime: until `free_model` or the game's end. A resource reload, a new renderer, and leaving
  or joining a world keep the model: it holds no texture, and the sprite is looked up by name
  at each draw.
- An engine without these calls refuses a wasm mod that imports them, whole, when it loads.

## A player's or humanoid's parts

`render_living_post` and `render_player_post` get a humanoid's parts as vanilla posed them this frame (`parts`,
`HumanoidModel.setupAnim`), read-only, to attach geometry to an arm or the head without
animating it again. Only `HumanoidMobRenderer`'s families have them (players, zombies and their
kin, skeletons, piglins) and armour stands; every other mob gets `None`, a cow included, though its model has a
head and a body. `PosedParts` is a fixed-size snapshot: `get(part)` or `iter()`. It is taken
from the vanilla body's own draw, so a part `render_player_pre` hid (below) has `visible` false.

`render_player_pre` can hide single parts of the vanilla player model instead of replacing all of
it: `hidden.hide(HumanoidPart::Head)`, as a mod drawing its own outer skin layer does.
`render_living_pre` hides parts of any mob's vanilla model the same way, by their names in the model:
`hidden.hide_named("nose")` leaves a villager's nose out, as a level of detail for a far crowd
does. A frame holds at most `MAX_HIDDEN_PARTS` (8) names of at most `MAX_PART_NAME` (24) bytes;
`hide_named` says `HideError::Full` or `HideError::BadName` past that. An unknown name refuses the draw at first use, reporting the mob type and part name.
Typed humanoid parts have separate storage, so all twelve fit alongside the eight names.

- Hiding happens after Skin Customization, for this frame only.
- A hidden part takes its children with it: the hat goes with the head, a sleeve with its arm.
- The body loses the part, and so do the layers drawn on the body's own model, as vanilla's
  `getParentModel()` layers do: a villager's type, profession and level, a spider's eyes. The
  armour, held items and other layers keep every part, and the cape, a layer of its own, stays.
- In `render_player_pre`, `hidden.hide_named("cape")` leaves out the player's cape instead (vanilla's
  `showCape`): what a mod's armour over the back needs, as Mekanism's MekaSuit hides it.

## Tinting a mob's or player's own model

`render_living_tint(entity, tint)` colours the model vanilla draws, or makes it see-through, without
replacing it. It is asked once a frame for each mob and player in view, this window's own included,
right after `render_living_pre` when neither pre hook canceled. `event.tint` starts white
(`0xFFFFFFFF`, ARGB) and multiplies the model's own tint (`LivingEntityRenderer.getModelTint`: a
tropical fish's base colour, a wet or angry wolf's), as vanilla's `ARGB.multiply` does. An alpha
below 255 draws the model translucent, as vanilla draws an invisible teammate's; on a body the game
already draws see-through it multiplies that body's alpha.

```rust,ignore
fn render_living_tint(&self, _: &dyn ClientHost, event: &mut RenderLivingTintEvent<'_>) {
    if event.entity.custom_name == Some("ghost") {
        event.tint = 0x80FF_FFFF; // half see-through
    }
}
```

Only the entity's own model takes the tint, with its emissive overlay and the parts a `.jem`
textures itself. Its armour, held items and other layers, and the mods' layers, keep their colours:
colour what it wears and holds with `render_worn_equipment` ([below](#a-living-entitys-armour-and-held-items)).
A type drawn by a mod's registered renderer draws its own colours. With no listener nothing is asked.

## A player's skin for your own model

A mod that builds a player's model itself (a 3D map drawing every player from above, a
portrait) textures it from the player's skin with `player_skin(entity)`. The answer says
where the skin (64x64) and the cape (64x32, `None` without one) lie in the GUI atlas,
the atlas entity quads sample (`WorldDrawn::atlas` in a native render mod), and whether
the model is slim (3-pixel arms). It is the skin this client draws: the downloaded one
once it is in the atlas, the profile's default until then, and for the local player the
cape follows the Skin Customization option. Downloaded skins share a few atlas slots, so
a region holds for the frame you ask in; ask each frame you draw. A mannequin answers
like a player, and every other entity answers `None`.

## Drawing the player's arms with a held item

In `render_hand`, call `host.local_player_arm_skin()` to get `(sprite, slim)` for
the local player. The key is the current first-person arm's atlas sprite: pass it
directly to `event.draw.model_part(part, sprite, 0xFFFFFF)`. If the player's skin
isn't in the atlas, the key uses the same Steve fallback as the ordinary arm
without changing `slim`. Skip drawing if the call returns `None`; read it again
when drawing rather than caching the key across frames.

Bake `minecraft:player_slim#main` and `minecraft:player#main` once with `bake_layer`
and choose the layer by `slim`. `event.render.hand` distinguishes the main and off
hand; the main arm is left when `host.gui_options().main_hand_left` is true,
and the off arm is the opposite. Pose the part in the draw context's hand space
(blocks, +x right, +y up, -z away). Return `Flow::Continue` to keep the default
held item in addition to the arm you drew.

## Hiding an entity's flames

`render_entity_flames_pre(id, kind, canceled)` is asked before the flames on a burning entity are drawn: mobs, armor
stands, players (this window's own in third person and in the inventory's preview too), dropped items, arrows, tridents
and thrown items. Cancel it to leave them out, as a Java mod does with the render state's `displayFireAnimation`:

```rust,ignore
fn render_entity_flames_pre(&self, _: &dyn ClientHost, event: &mut RenderEntityFlamesPreEvent<'_>) -> Flow {
    if event.kind == "minecraft:zombie" { Flow::Cancel } else { Flow::Continue }
}
```

The inventory's preview of your own player asks separately from the world, so in third person with the inventory open
the same player is asked twice in a frame: answer both the same way.

Only the flames go: the entity and its shadow are drawn as before and it keeps burning. The fire over the screen in
first person is `extract_block_screen_effect`'s.

## A living entity's armour and held items

`render_worn_equipment(entity, equipment)` comes right after `render_living_pre` for every mob
and player in view whose pre hooks didn't cancel, this window's own player included. `equipment`
(`EquipmentRender`) starts with everything shown and untinted; it changes what the entity wears and
holds this frame without replacing its model, as a mod that hides armour or colours a shield by
its state does:

```rust,ignore
fn render_worn_equipment(&self, _: &dyn ClientHost, event: &mut RenderWornEquipmentEvent<'_>) {
    use mod_api::{EquipmentRenderPart as Part, EquipmentRenderSlot as Slot};
    event.equipment.hide(Slot::Head, Part::Base);
    event.equipment.tint(Slot::OffHand, 0xFF_4040);
}
```

- The slots (`EquipmentRenderSlot`) are `Head`, `Chest`, `Legs` and `Feet`; `Body` (a wolf's,
  horse's or nautilus's armour, a llama's carpet, a happy ghast's harness); `Elytra`, the wings,
  a slot of its own though worn in the chest slot; and `MainHand` and `OffHand`. `Head` also
  covers the item `CustomHeadLayer` draws on the head (a carved pumpkin, a skull).
- `hide(slot, part)` leaves out `Part::Base`, the piece with all that is drawn over it (its dyed
  and emissive layers, its glint and trim), or only its `Part::Glint` or its `Part::Trim`.
- `tint(slot, rgb)` multiplies the colour the slot draws in by `0xRRGGBB`, channel by channel; the
  high byte is ignored. It reaches the piece, its dyed and emissive layers and its trim, not its
  glint. A second tint, from the same mod or the next, multiplies the first.
- Only what Horizon draws for a slot changes: a mob's armour has no trim drawn and a body armour no
  glint, so hiding those does nothing. The body, its other layers, the cape and the mods' layers
  stay; hide model parts with `render_living_pre`.
- It holds for this frame and this entity only. The screens' previews of the player (the
  inventory's) are drawn as vanilla draws them.

It is a hook of its own rather than a field of `RenderLivingPreEvent` so that wasm mods built
before it keep loading.

## How long the first-person swing takes to draw

`first_person_swing_duration` lets a viewmodel mod draw the swing slower or faster. It is asked each time
the local player is to swing, a held attack included. `item_ticks` is the held item's own swing duration;
`ticks` comes in as vanilla's for this swing, with Haste, Conduit Power and Mining Fatigue applied.

```rust,ignore
fn first_person_swing_duration(&self, _: &dyn ClientHost, event: &mut FirstPersonSwingDurationEvent<'_>) {
    // Slower than the item swings, whatever effects the player has.
    event.ticks = event.item_ticks * 3 / 2;
}
```

Only the first-person hand is drawn over it. The swing itself, the player model, what the server and other
players see, and when hits and digs land stay vanilla's. A value outside 1 to 1200 keeps vanilla's.

## The look of one item stack

`item_look` draws one stack with another item model or dye colour, wherever the item is drawn: slots, hands,
dropped, thrown and framed. It is given the stack, so a mod can choose by name, components or count:

```rust,ignore
fn item_look(&self, host: &dyn ClientHost, event: &mut ItemLookEvent<'_>) {
    if event.stack.display_name_plain(host).as_deref() == Some("Ruby Blade") {
        *event.model = Some(Identifier::parse("example:ruby_sword").unwrap());
        *event.dye = Some(0xC0_1030);
    }
}
```

`model` is the value `minecraft:item_model` takes; one that isn't loaded keeps the stack's own. `dye` shows on
a model with a dye tint. Only the picture changes. Worn armour layers aren't drawn from an item model, so they
are not covered.

## Unlit drawing

`BlockEntityDrawContext::unlit(true)` makes what is drawn next full bright with no directional
shading, until `unlit(false)` or the end of the draw (each draw starts with it off). It is vanilla's
`eyes` render type (`RenderTypes.eyes`: a spider's or an enderman's eyes) and NeoForge's unlit render
types: every face shows its texture times its tint, whichever way it faces and however dark it is
around it. It covers `quad`, `cube`, `block`, `model`, `model_part` and `item`, lit at full light
(15 block, 15 sky, through the lightmap) whatever `set_light` says. Text keeps its own `glowing`;
terrain models and fluids are unchanged. A model drawn unlit is drawn on the CPU, not as a prepared
copy. It works alike in block entities, entity renderers and entity layers, which all draw through
this context:

```rust,ignore
draw.unlit(true);
draw.model_part(&self.eyes, "mymod:entity/golem_eyes", 0xFFFFFF);
draw.unlit(false);
```

### Posing a player's body

`set_player_pose(player, who, player_ref, pose)` lets a mod pose a player's head, body, arms and legs, as an emote
or a body tracker does. It is asked once a frame for each other player in the level and for this
window's own player, before the frame draws any of them, and only while a mod listens: with none,
nothing is posed or built. `player` is the render state at the frame's partial tick (`partial`,
`age`), so a mod times its animation between ticks itself; `who` is the profile name and whether it
is this window's own player, and `player_ref` its handle, whose `uuid()` is the one the server knows the player
by, so a pose a mod's payload names by UUID finds its model. A player whose name or UUID the client
doesn't know yet is not asked, as for `render_player_pre`.

`pose` is a `PlayerBodyPose` holding the six `POSABLE_PARTS` (`Head`, `Body`, `RightArm`,
`LeftArm`, `RightLeg`, `LeftLeg`): `at_rest(part)` before any animation, `vanilla(part)` as vanilla
posed it this frame (walking, swinging, sneaking, a Horizon emote laid over it) and `get(part)` as
it draws. Each is a `PartPose` relative to the part's parent, in model pixels (y down) and radians.
`set(part, part_pose)` draws the part with that pose this frame; it says `PoseError::NotPosable` for
an outer layer and `PoseError::NotFinite` for a pose with a NaN or infinite number. `reset(part)`
gives the part back to vanilla, straight. A part no listener set draws as vanilla posed it. A mod's own
tests build the body with `PlayerBodyPose::new(at_rest, vanilla)`, two functions from a part to its pose.

The arms, legs and body (`BENDABLE_PARTS`) also bend half way down, at the elbow, knee or waist,
as bendy-lib bends them: `set_bend(part, axis, angle)` turns the limb's lower half (the body's
upper half) by `angle` radians about the horizontal axis through the joint that is the model's x
axis turned by `axis` radians about y. At `axis` 0 it bends as `x_rot` turns the part: a negative
angle swings a forearm forwards (raised to the chest), a positive one bows the chest forwards; at
`axis` π/2 it bends sideways. It says `PoseError::NotBendable` for any other part
and `bend(part)` gives back `(axis, angle)`. The bend is relative to the limb's own pose, vanilla's
or the one a mod set, and the sleeve or trouser leg, armour and a held item follow the lower half;
the jacket, chestplate, cape and elytra follow the body's upper half. The head and arms are parts
of their own, not the body's: to carry them with a bowing chest, turn their poses about the waist
(6 pixels down the body, the joint) as well, as PlayerAnimationLibrary does for its `torso` bend.

The whole model also moves, turns and scales as one: `set_root(part_pose)` takes a `PartPose`
whose `x`, `y`, `z` move it in model pixels (y down: a negative `y` lifts it), whose rotations
(radians, turned z, then y, then x) turn it about the middle of the body, 12 model pixels above
the feet, and whose scales scale it about that point, as PlayerAnimationLibrary's `body` bone
does. A whole turn or more is drawn as asked, not clamped, so a back flip goes round. Everything
the model draws turns with it: its outer layers, armour, held items, cape, elytra and the layers
mods added. The name tag and the shadow stay where vanilla puts them. `root()` gives it back,
`reset_root()` draws the model where vanilla puts it again, and like the parts it lasts this
frame only. It says `PoseError::NotFinite` for a NaN or infinite number.

```rust,ignore
fn set_player_pose(&self, _: &dyn ClientHost, event: &mut SetPlayerPoseEvent<'_>) {
    // Wave: the right arm up, swinging at the frame's partial tick.
    let t = event.player.age;
    let mut arm = event.pose.vanilla(HumanoidPart::RightArm).unwrap();
    arm.x_rot = -2.8;
    arm.z_rot = 0.4 * (t * 0.5).sin();
    let _ = event.pose.set(HumanoidPart::RightArm, arm);
    // And the forearm bent forward, as far as it waves sideways.
    let _ = event.pose.set_bend(HumanoidPart::RightArm, 0.0, -1.0 - arm.z_rot);
}
```

- What a mod sets lasts this frame only: to hold a pose, set it every frame.
- The outer layers follow the part they cover (the hat its head, a sleeve its arm), and so do
  the armour, held items, cape, the layers mods added and the `parts` the post hooks get.
- It is drawn the same on the GPU-posed path as on the CPU one. A bend turns a half whole (the
  part is two boxes, not a bent mesh): a band between the halves fills the outer side, and at a
  sharp bend its corners show a little past the part. A pack's custom player model (`.jem`) and
  the first-person arms do not bend, and the `parts` the post hooks get give the arm, not the
  forearm.
- It is visual only, on this client: the server and other players see nothing of it.

## Text and animation in block entities

`BlockEntityDrawContext::item_tinted` draws an item stack under the current pose like
`BlockEntityDrawContext::item`, multiplying every vertex colour by a straight-alpha `0xAARRGGBB`
tint (including tinted model layers). Below full alpha (`argb >> 24 < 255`), plain and foil item
quads move to the translucent item sheet so they draw alpha-blended (in submission order, like
the other translucent items); foil quads take a faded-glint sheet whose alpha follows the tint
rather than stopping at the glint strength. `0xFFFFFFFF` matches `item` with no extra pass, and
alpha `0` draws nothing and returns `false`.

`BlockEntityDrawContext::text` draws a component under the current pose in font pixels,
with its styles and the frame's light. Its RGB colour is opaque. Glowing text uses full
light; `Some(0)` is a black outline, not an absent outline. `text` and `text_width`
return the styled advance rounded up, as vanilla `Font.width` does. Use half that width
to centre a line. Kept text retains its glyphs, including obfuscated glyph choices,
until it is drawn again. Kept block-entity geometry (`draw.keep()`) is invalidated
when the dimension, block state, block entity, light, or font glyph cache changes;
when resource packs reload, the renderer resets its atlas, or the world is left; or
when the block entity goes undrawn for 100 game ticks (or game time jumps backwards)
and is swept.

Spinning parts use the client's animation clock: level-running texture ticks plus the
level's partial tick, not the camera's partial tick or the server's day time. Pausing
holds that clock; `/tick freeze` holds the level partial at 1 and stops texture ticks.
Camera motion during a freeze does not spin a part backwards. Server time updates do
not reset animation. Held-arm, hand, mob and scene draws use this same level partial.

## Copycat faces

Ask `block_sprites` for the material's side faces, then use each face's `texture` and
`quad_on(side, from, to)` to draw it on your box. The result supplies outward-wound
corners and a UV rectangle in texels, preserving the material's rotations and mirrors
and cropping to your box. It returns `None` for a slanted or sheared texture mapping
that cannot be represented by a rectangle; use another drawing route rather than
substituting an upright texture.

Multiply tinted faces by `block_tint_color(state, face.tint_index, pos)` at their world
position. Untinted faces return `None`. Water faces use tint index 0 and the world's
water colour, including resource-pack water colormaps; other water indices return
`None`. This differs from `fluid_box`, whose colour comes from its fluid stack.

## Texture pixels on the CPU

A mod that colours things by the player's own textures without drawing them on the GPU
(a map averaging each block's top, a software renderer) reads them with
`sprite_pixels(&sprites)`. Find the sprites with `block_sprites` or `texture_sprites`;
each answer is RGBA8, rows top to bottom, square (`rgba.len()` is edge × edge × 4):
at the sprite's own native edge when it exceeded the arrays' chosen edge, and at the
arrays' edge otherwise. Resource packs are included. An animated sprite gives
the frame it starts on. A sprite past the arrays' layers gives `None`, and so does every
sprite on a client that loaded no pixels.

The game keeps the pixels compressed once the GPU has them, and each call uncompresses
the whole store once: ask for every sprite you need in one call, and again only when
`block_sprites_version` changes. One call returns at most 256 MiB, the default texture
budget, and returns `Err` without reading anything past that; ask in parts then.

## Item sprites

Ask `item_sprites(&items)` for the sprites each item's default GUI model draws (resource
packs included), resolved for a default stack with no components at seed 0. It is a
published asset read, available in Setup, Reloading and World alongside `block_sprites`.

Each `ItemSprites` entry lists:

- `layers`: every distinct sprite (its `texture` and `tint_index`) drawn by the resolved
  layers' baked quads, in draw order. Generated items report `layer0`, `layer1`, and so on
  with their layer number as `tint_index`; block items report their faces' textures and
  `tintindex` (`-1` for untinted). Layers drawn by a special model renderer (such as a
  shield) have no quads and add nothing.
- `particle`: the first layer's particle sprite, if it has one.

Unknown item keys return `None`. Ask again after a resource pack reload: the answer is
resolved against the packs loaded at call time.
