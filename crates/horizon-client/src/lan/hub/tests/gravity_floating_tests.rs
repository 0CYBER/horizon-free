//! `ServerGamePacketListenerImpl.getMaximumFlyingTicks(this.player)` reads the player's own
//! gravity (`LivingEntity.getDefaultGravity`, its `minecraft:gravity` attribute), so a guest
//! whose gravity a mod or `/attribute` lowered may hover longer before the flying kick (#20670).
use super::*;

#[test]
fn a_guest_with_half_gravity_may_hover_twice_as_long() {
    let root = std::env::var_os("HORIZON_TEST_RESOURCES")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../.local/horizon-client")
                .join(horizon_core::VANILLA_VERSION)
        });
    if !root.join("movement-properties.nbt").exists() {
        return; // CI has no vanilla data.
    }
    let assets = crate::assets::Assets::load(&root).unwrap();
    let resources = crate::motion::MotionResources::load(&root, &assets).unwrap();
    let mut body =
        crate::motion::PlayerMotion::new(&resources, horizon_core::geometry::Vec3::ZERO).unwrap();
    // 0.08 halved: getMaximumFlyingTicks is ceil(80 * 0.08 / 0.04) = 160.
    body.set_modifier(
        "minecraft:gravity",
        "test:low_gravity",
        -0.5,
        "add_multiplied_total",
        true,
    )
    .unwrap();
    let (mut hub, _rx) = hub_with_a_guest();
    hub.guests.update(0, |g| {
        g.motion = Some(Box::new(body));
        g.client_is_floating = true;
    });
    let mut events = Vec::new();
    for _ in 0..160 {
        hub.tick_floating(0, &mut events);
    }
    assert!(events.is_empty(), "160 ticks of hovering are allowed");
    hub.tick_floating(0, &mut events);
    assert!(
        matches!(&events[..], [HostEvent::Warn(line)] if line.contains("floating too long")),
        "the 161st tick kicks"
    );
}
