# Textures made at run time

A client mod that makes its images while the game runs (an emoji set it downloaded, a map or camera feed, a gauge,
glyphs from its own font) creates each one under a name and draws it in the HUD or in the world, with no resource
reload. This is vanilla's `DynamicTexture`: Java registers one with `TextureManager.register(id, texture)`, sends its
pixels with `DynamicTexture.upload()`, draws it with `GuiGraphics.blit(id, ...)` or an entity `RenderType`, and
frees it with `TextureManager.release(id)`. In Horizon each live dynamic texture owns a standalone `Rgba8Unorm` GPU
texture (nearest filtering and repeat addressing by default, one mip) keyed by its id.

```rust,ignore
use mod_api::prelude::*;
use mod_api::{DynamicTextureError, Identifier};

const SMILE: &str = "mymod:emoji/smile";

/// Upload one emoji: 32 by 32 pixels, row by row from the top left, four bytes (RGBA) each.
/// `made` says whether this mod already created it.
fn upload_smile(
    host: &mut dyn ClientHost,
    made: &mut bool,
    rgba: &[u8],
) -> Result<(), DynamicTextureError> {
    let id = Identifier::parse(SMILE).unwrap();
    if *made {
        // Already created by this mod: give it the new pixels instead.
        return host.update_dynamic_texture(&id, 32, 32, rgba);
    }
    // `NameTaken` here means a pack's sprite holds the name: there is no image to update.
    host.create_dynamic_texture(&id, 32, 32, rgba)?;
    *made = true;
    Ok(())
}

fn gui_render_post(&self, _: &dyn ClientHost, event: &mut GuiRenderPostEvent<'_>) {
    // The whole image (`src` in its own pixels), drawn over 9 by 9 GUI pixels.
    event
        .batch
        .sprite(SMILE, [0.0, 0.0, 32.0, 32.0], [8.0, 8.0, 9.0, 9.0], None);
}
```

The calls are on the client host. Create, update and free mutate the dynamic-texture table, so they take
`&mut dyn ClientHost`: call them from a hook that has it, such as `client_tick_post`, not from inside a draw.

- **`create_dynamic_texture(id, width, height, rgba)`** allocates a standalone GPU texture of `width` x `height`
  pixels and applies its initial upload before the next draw, sampling nearest with repeat addressing.
  When called from `render_frame_pre`, the texture is visible in that same frame.
- **`create_dynamic_texture_with(id, width, height, rgba, sampler)`** does the same with explicit filtering and
  addressing from a `DynamicTextureSampler`. Build one with `DynamicTextureSampler::new(filter, address)` or start
  from `DynamicTextureSampler::default()` (nearest + repeat, matching `create_dynamic_texture`) and assign its
  fields. Set `filter` to `DynamicTextureFilter::Linear` for smooth scaling, and `address` to
  `DynamicTextureAddress::ClampToEdge` to stop opposite-edge texels bleeding near UV `0.0` / `1.0`. The sampler
  stays with the texture when `update_dynamic_texture` changes its size.
- **`update_dynamic_texture(id, width, height, rgba)`** replaces its pixels and may change its size. The upload is
  applied before the next draw; when called from `render_frame_pre`, it is visible in that same frame. Update when
  the image changed, not every frame: each full update stages and uploads the whole image.
- **`update_dynamic_texture_region(id, origin, size, rgba)`** uploads a sub-rectangle `[origin, origin + size)` into
  an existing texture without reallocating or re-uploading the rest of the image.
- **`free_dynamic_texture(id)`** removes the name at once and queues the GPU texture for release. An image never
  freed lasts until the game ends.
- **`dynamic_texture_budget()`** reports the real remaining room under the calling mod's budget: how many more
  images it may create and how many more bytes of live pixels it may add (four a pixel).

## Where it draws

A live dynamic texture can be drawn in the HUD, on player models, and in world entity/block-entity draws:

- `DrawContext::sprite(id, src, dst, tint)` binds the standalone texture directly; `src` is in the image's own
  pixels.
- `DrawContext::sprite_quad(id, corners, uv, tint)` binds it as one rotated or skewed quad, with per-corner
  texture coordinates in sprite units (`0.0` to `1.0` across the image); values outside that range follow
  the texture's sampler (repeat by default, or as chosen with `create_dynamic_texture_with`).
- `gui_sprite(&id)` returns the texture's unit UV region `[0.0, 0.0, 1.0, 1.0]` and pixel size.
- An inline atlas object in text, `TextContent::Object(TextObject::Atlas { atlas: "minecraft:gui".into(), sprite:
  "mymod:emoji/smile".into(), fallback: None })`, draws it in one 8 x 8 glyph cell. That is how a chat emoji works:
  in `client_chat_received`, replace `message` with a `Text` whose `:smile:` spans are such objects. The text box the
  player types in holds plain characters, so it shows `:smile:` until the message is sent.
- A 64 x 64 dynamic texture can be drawn with `DrawContext::player_skin` or selected by `Hooks::resolve_player_skin`
  for the player body, first-person arm, and inventory preview.
- In entity and block-entity world draws, obtain a memoized `RenderTypeRef` from `RenderAssets::entity_solid`,
  `entity_cutout`, or `entity_translucent` and submit quads with `BlockEntityDrawContext::textured_quad` using unit
  UVs `[0.0, 1.0]`. Per-frame pixel updates appear without rebuilding geometry.

By default sampling is nearest filtering with repeat addressing and one mip level; use `create_dynamic_texture_with`
to choose linear filtering or clamp-to-edge addressing for a texture. Because each texture is standalone rather
than packed into the GUI atlas, it has no neighbours that can bleed into its edges in texture space.

## Names

The id is in a namespace the calling mod owns: its own id (`mymod:...`) or another namespace its manifest declares;
the path is the mod's to choose. A mod never changes another's image: an id outside its namespaces, or `minecraft:`,
is `NotOwned`. An id that already names an image, or a GUI sprite of the packs, is `NameTaken` on create.

An id has two forms, `mymod:emoji/smile` and `mymod:gui/sprites/emoji/smile`: `DrawContext::sprite` and
`gui_sprite` find the first, and an inline atlas object of `minecraft:gui` looks for the second first. They don't
map one onto the other: a pack's sprite in the `mymod:gui/sprites/...` form is not found by `DrawContext::sprite`
or `gui_sprite` under the short id. So while either form names an image or a pack's sprite, `create` refuses the
other one too, whichever came first. That way one id always draws one picture.

## Limits and refusals

There is no atlas page and no slot allocator, but each mod has a live budget: at most 4096 live dynamic textures
and 512 MiB of live pixels (four bytes a pixel) at once. The pixel copies queued for the next frame are bounded by
the same 512 MiB byte budget. A full `update_dynamic_texture` replaces that texture's queued pixels in place keeping
its sampler, and `free_dynamic_texture` drops any queued copies for it, so repeated creates, updates and frees do
not grow the pending queue. Freeing a texture, shrinking one, or releasing a mod returns its room at once. The
other dimension limit is the active GPU's maximum 2D texture side (defaulting to `8192` before the renderer has
initialized).

Mods over the new budget will start seeing `OverBudget` where they previously grew without limit: check
`dynamic_texture_budget()` before creating in a loop, and free or shrink textures you no longer need.

Every call answers `Result<_, DynamicTextureError>`, and a refused call changes nothing:

| Refusal | When |
|---|---|
| `NotOwned` | the id is outside the calling mod's namespaces, or the image is another mod's |
| `BadSize` | a side is 0, or the pixels are not `width * height * 4` bytes |
| `TooLarge` | a side exceeds the active GPU's maximum 2D texture dimension |
| `OutOfBounds` | `update_dynamic_texture_region` has `origin + size` outside the texture's current dimensions |
| `NameTaken` | `create` of an id that names an image or a GUI sprite, in either form |
| `OverBudget` | the call would take the mod past its live image/byte budget or its queued-copy byte budget |
| `Unknown` | `update`, `update_region`, or `free` of an id that names no image |
| `Unavailable` | called on a logical server, or outside a client mod context |

`NoSlot` remains on `DynamicTextureError` for compatibility only; standalone GPU textures never return it.
`OverBudget` is now returned. Match `DynamicTextureError` non-exhaustively so future variants do not break callers.

## Resource reloads

A resource pack change rebuilds the GUI atlas, not the standalone dynamic-texture store. Live dynamic GPU textures
survive resource reloads and renderer rebuilds on the same GPU device until explicitly freed, with no re-upload
needed. Live dynamic textures resolve ahead of pack sprites in `DrawContext::sprite`, `gui_sprite`, and inline atlas
objects, so a resource pack added later under a live dynamic texture's id does not shadow it while it remains live.

## Sprites made at load instead

An image that does not change while the game runs can be a GUI sprite source instead
(`Hooks::register_sprite_sources` and `Hooks::sprite_source` listed in `assets/minecraft/atlases/gui.json`): the
atlas stitches its `SpriteSourceOutput::Pixels` or `SpriteSourceOutput::Texture` entries at every load and reload.
For example, a source that publishes `mymod:treasure` can use that ID in `gui_sprite`, `DrawContext::sprite`
and map decorations. A GUI source does not populate the blocks atlas. `Hooks::register_runtime_sprites`
still accepts PNGs for both the GUI and blocks atlases. Use a dynamic texture for a downloaded image set, a live
render target, or anything the mod makes after startup.
