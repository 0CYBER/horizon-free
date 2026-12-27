# Sky, fog and clouds

Ambient visual-effect mods change what one player sees without changing the world. These
client hooks cover the sky's time and weather, the fog, the clouds and the stars. Each is
asked only while a world is drawn, never on the title screen's panorama, and each changes
the picture only: the dimension, gameplay and the server keep their own values.

## Time and weather

`sky_environment` is asked with the time of day and the rain and thunder levels the frame
is about to draw. Set them to show another time or weather to this player: noon while
building, clear skies for a recording, night on a daytime server. The sun, moon and stars,
the sky's and fog's colour, the sky's light, the clouds and rain or snow follow. The
level's clock and weather do not move, and nothing is sent.

```rust,ignore
fn sky_environment(&self, _: &dyn ClientHost, event: &mut SkyEnvironmentEvent) {
    // Noon of the same day, clear and calm (keeping the time when noon doesn't fit).
    let noon = i128::from(event.day_time).div_euclid(24000) * 24000 + 6000;
    event.day_time = i64::try_from(noon).unwrap_or(event.day_time);
    event.rain = 0.0;
    event.thunder = 0.0;
}
```

Rain and thunder count only where the dimension has weather, and values that are not
finite keep the level's.

## Fog

Two hooks split vanilla's fog work:

- `compute_fog_color` adjusts the computed fog RGB before upload. Only finite RGB
  components in 0..=1 are accepted; alpha and the distances stay unchanged.
- `render_fog` changes the final `FogData`: colour and the environment, render-distance,
  sky and cloud distances. A colour or distance that is not valid keeps the original whole
  fog.

Both are asked after the ordinary biome, weather and effect calculation, with the camera
position and a `FogType` (`Atmospheric`, water, lava, powder snow). Use
`sky_environment` for time-of-day colour changes and these hooks for a tint or a shorter
view distance that is not vanilla's.

## Night vision

`night_vision_scale` sets how strongly night vision brightens the view. It is asked while
the local player has the effect, with `scale` set to vanilla's value: 1, or a flicker
between 0.4 and 1 in the last ten seconds. Set `event.scale` to 1 to stop the flicker, or
lower to weaken the effect. The lightmap, the fog and the sky use the answer. A value that
is not finite or is outside 0..=1 keeps vanilla's. Darkness keeps night vision out of the
fog whatever a mod answers, and conduit power's water vision does not ask.

## Darkness

`darkness_scale` sets how strongly darkness dims the view, without changing the player's Darkness
Pulsing option. It is asked while the local player's darkness is drawn, with `scale` set to that
option. Set `event.scale` to 0 for no dimming and no pulse, or lower to weaken both. The lightmap
and shader packs use the answer; the fog that darkness draws stays. A value that is not finite or
is outside 0..=1 keeps the option's.

```rust,ignore
fn darkness_scale(&self, _: &dyn ClientHost, event: &mut DarknessScaleEvent) {
    // At most a quarter of the effect.
    event.scale = event.scale.min(0.25);
}
```

## Clouds

`compute_cloud_color` is asked with the RGBA colour the clouds are drawn with, after the
dimension's `visual/cloud_color` is sampled and before the cloud mesh is prepared. Write
`color` to tint the clouds for this player, or set its alpha to 0 to hide them. Only
finite components in 0..=1 are accepted; any other write keeps the game's whole colour.

```rust,ignore
fn compute_cloud_color(&self, _: &dyn ClientHost, event: &mut ComputeCloudColorEvent<'_>) {
    // A warm sunset tint; alpha keeps the dimension's cloud visibility.
    *event.color = [1.0, 0.6, 0.4, event.color[3]];
}
```

## Stars

The star mesh and its draw are separate:

- `build_stars` lends the deterministic star triangle list before it is uploaded, once
  per renderer. Replace it to add, move or remove stars; the same mesh feeds the built-in
  stars and a resource pack's `core/stars` shader.
- `render_stars` is asked before a nonempty star draw, with the frame's angle, brightness
  and the transform from star space into the world. Cancel it to skip that draw, not the
  sun, moon or sky.

`celestial_sky` adds textured triangles to the camera-relative sky before the celestial
bodies, for a mod's own sky layer.

## Limits

Answer fast and keep requests bounded: the per-frame hooks run every frame (the sky hook
may run more than once per frame), `build_stars` runs once per renderer, and none of them may
hold state across frames in the event. See the
[API reference](../../reference/api.md) for the generated signatures and each hook's
full contract.
