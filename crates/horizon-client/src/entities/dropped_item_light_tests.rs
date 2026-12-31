use super::*;

fn item(previous_y: f64, y: f64) -> ItemEntity {
    ItemEntity {
        previous: Vec3::new(0.5, previous_y, 0.5),
        ..dropped_item(Vec3::new(0.5, y, 0.5), ItemStack::new("minecraft:stone", 1))
    }
}

/// `Entity.getLightProbePosition` is the eye position, and `EntityType.ITEM`
/// declares `eyeHeight(0.2125)`. The item used to be lit from the cell of
/// `base + 0.1`, so a falling item at y = 64.85 read the cell at 64 (block
/// light of the floor) while its eye at 65.0625 is in the cell at 65.
#[test]
fn a_dropped_item_is_lit_from_the_block_its_eye_is_in() {
    let falling = item(64.85, 64.85);
    let probe = falling.light_probe(1.0);
    assert_eq!(probe[1], 64.85 + f64::from(0.2125f32));
    assert_eq!(probe[1].floor(), 65.0);
    // The old probe, `(y + 0.1).floor()`, and the base cell itself.
    assert_eq!((64.85_f64 + 0.1).floor(), 64.0);
    assert_eq!(64.85_f64.floor(), 64.0);
    // Resting on a block top the two agree: the eye is 0.2125 up.
    let resting = item(64.0, 64.0);
    assert_eq!(resting.light_probe(1.0)[1].floor(), 64.0);
    assert_eq!(resting.light_probe(1.0)[1], 64.0 + f64::from(0.2125f32));
}

/// Vanilla's item eye height is the `float` `0.2125F` in
/// `EntityDimensions`, widened to `double` by `getEyeY`; the widened
/// value differs bit-for-bit from the `f64` literal `0.2125`.
#[test]
fn a_dropped_item_eye_height_is_the_widened_float() {
    let widened = f64::from(0.2125f32);
    assert_eq!(widened.to_bits(), f64::from(0.25f32 * 0.85f32).to_bits());
    assert_ne!(widened.to_bits(), 0.2125f64.to_bits());
    assert_eq!(ItemEntity::EYE_HEIGHT.to_bits(), widened.to_bits());
    let resting = item(64.0, 64.0);
    assert_eq!(
        resting.light_probe(1.0)[1].to_bits(),
        (64.0 + widened).to_bits()
    );
    assert_eq!(resting.fluid_eye_y().to_bits(), (64.0 + widened).to_bits());
}

/// `Entity.getLightProbePosition(partialTick)` follows `getPosition(partialTick)`:
/// an item falling a block in one tick is probed halfway between the two
/// positions in the middle of the frame. The old code read the tick's own
/// position, so the light jumped a frame early.
#[test]
fn an_item_probe_follows_the_frame() {
    let falling = item(64.0, 65.0);
    let mid = falling.light_probe(0.5);
    assert_eq!(mid[1], 64.5 + f64::from(0.2125f32));
    assert_eq!(mid[1].floor(), 64.0);
    assert_eq!(falling.light_probe(1.0)[1].floor(), 65.0);
    // Across x and z too, not just down.
    let sliding = ItemEntity {
        position: Vec3::new(1.5, 64.0, 0.5),
        previous: Vec3::new(0.5, 64.0, 0.5),
        ..item(64.0, 64.0)
    };
    assert!((sliding.light_probe(0.5)[0] - 1.0).abs() < 1e-9);
}

/// `EntityRenderer.getBlockLightLevel` is `isOnFire() ? 15 : the level's
/// block light`, and the sky light is never overridden. A dropped item was
/// drawn at the level's block light while it burned.
#[test]
fn a_burning_item_is_drawn_at_full_block_light() {
    let light = |sky: u8, block: u8| (sky << 4) | block;
    let cold = item(64.0, 64.0);
    assert_eq!(cold.render_light(light(15, 0)), (15 * 16) as u32);
    assert_eq!(cold.render_light(light(0, 9)), ((9 * 16) << 8) as u32);
    let burning = ItemEntity {
        fire_ticks: 160,
        ..item(64.0, 64.0)
    };
    // Daylight, dark block: the block light goes to 15, the sky stays.
    assert_eq!(
        burning.render_light(light(15, 0)),
        ((15 * 16) | ((15 * 16) << 8)) as u32
    );
    // A dark cave: 15 block light, still no invented sky light.
    assert_eq!(burning.render_light(light(0, 0)), ((15 * 16) << 8) as u32);
}
