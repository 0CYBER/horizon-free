# Fishing outside water

A vanilla bobber floats and fishes only in water. Answer `fishing_medium` to float it somewhere
else: over lava, in the void under a skyblock island, on a cloud.

```rust,ignore
// Fish the void below Y 0, with the mod's own loot table and a shorter wait.
fn fishing_medium(
    &self,
    _: &dyn Host,
    event: &mut FishingMediumEvent<'_>,
) -> Option<FishingMedium> {
    (event.position.y < 1.0).then(|| {
        let mut medium = FishingMedium::new(0.0);
        medium.loot_table = Identifier::parse("mymod:gameplay/void_fishing").ok();
        medium.lure_ticks = Some((40, 200));
        medium
    })
}
```

The hook is asked each tick for a bobber that is out of water and hooked to no entity. In the block
of `surface` or below, the bobber counts as in water: it bobs toward `surface`, waits, bites and
reels in, and the catch counts as open water. Above it, it falls as usual. The first mod to answer
wins.

The server asks for its bobbers, and each client asks again for the ones it draws. Answer the same
on both sides, from the position and what both know, so give the mod to both. A client without it
draws the bobber sinking until the server moves it back.
