# Clear View

The shader pack that comes with the game (docs/shaders.md), off until it is picked: one post pass with a soft tone
curve, contrast, vibrance, a slight split tone and a vignette. It reads only the pixel it draws, no depth and no
neighbours, so it suits integrated graphics. `Strength` at 0 is the game's own picture.
Check it with `horizon-shader check crates/horizon-shader-api/packs/clear_view`.
