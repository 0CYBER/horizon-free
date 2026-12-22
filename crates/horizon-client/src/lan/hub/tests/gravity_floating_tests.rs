//! `ServerGamePacketListenerImpl.getMaximumFlyingTicks(this.player)` reads the player's own
//! gravity (`Entity.getGravity`: `isNoGravity` first, else `LivingEntity.getDefaultGravity`,
//! its `minecraft:gravity` attribute), so a guest whose gravity a mod or `/attribute` lowered
//! may hover longer before the flying kick (#20670), and one with the flag set never kicks.
use super::*;

/// A guest 0 hovering with this body.
fn floating_guest(body: crate::motion::PlayerMotion) -> Hub {
    let (mut hub, _rx) = hub_with_a_guest();
    hub.guests.update(0, |g| {
        g.motion = Some(Box::new(body));
        g.client_is_floating = true;
    });
    hub
}

/// The vanilla movement resources, or `None` where CI has no vanilla data.
fn vanilla_body() -> Option<crate::motion::PlayerMotion> {
    let root = std::env::var_os("HORIZON_TEST_RESOURCES")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../.local/horizon-client")
                .join(horizon_core::VANILLA_VERSION)
        });
    if !root.join("movement-properties.nbt").exists() {
        return None;
    }
    let assets = crate::assets::Assets::load(&root).unwrap();
    let resources = crate::motion::MotionResources::load(&root, &assets).unwrap();
    Some(crate::motion::PlayerMotion::new(&resources, horizon_core::geometry::Vec3::ZERO).unwrap())
}

/// Hover `ticks` ticks; the warn of the tick it was kicked.
fn hover_warn(hub: &mut Hub, ticks: u32) -> Option<String> {
    let mut events = Vec::new();
    for _ in 0..ticks {
        hub.tick_floating(0, &mut events);
    }
    events.into_iter().rev().find_map(|e| match e {
        HostEvent::Warn(line) => Some(line),
        _ => None,
    })
}

#[test]
fn a_guest_with_half_gravity_may_hover_twice_as_long() {
    let Some(mut body) = vanilla_body() else {
        return; // CI has no vanilla data.
    };
    // 0.08 halved: getMaximumFlyingTicks is ceil(80 * 0.08 / 0.04) = 160.
    body.set_modifier(
        "minecraft:gravity",
        "test:low_gravity",
        -0.5,
        "add_multiplied_total",
        true,
    )
    .unwrap();
    let mut hub = floating_guest(body);
    assert!(
        hover_warn(&mut hub, 160).is_none(),
        "160 ticks of hovering are allowed"
    );
    let kicked = hover_warn(&mut hub, 1);
    assert!(
        kicked
            .as_deref()
            .is_some_and(|line| line.contains("floating too long")),
        "the 161st tick kicks: {kicked:?}"
    );
}

/// `Entity.getGravity` is `isNoGravity` first: with the flag set a guest never kicks, however
/// long it hovers and whatever its gravity attribute says.
#[test]
fn a_no_gravity_guest_is_never_kicked_for_floating() {
    let Some(mut body) = vanilla_body() else {
        return; // CI has no vanilla data.
    };
    body.no_gravity = true;
    let mut hub = floating_guest(body);
    assert!(
        hover_warn(&mut hub, 1000).is_none(),
        "a no-gravity guest never kicks"
    );
}

/// The flag is read before the attribute: the same body kicks at 81 ticks with it unset and
/// never at all with it set.
#[test]
fn no_gravity_replaces_the_gravity_attribute() {
    let Some(body) = vanilla_body() else {
        return; // CI has no vanilla data.
    };
    let mut hub = floating_guest(body.clone());
    assert!(hover_warn(&mut hub, 80).is_none());
    assert!(hover_warn(&mut hub, 1).is_some());

    let mut hub = floating_guest(body);
    hub.guests
        .update(0, |g| g.motion.as_mut().unwrap().no_gravity = true);
    assert!(hover_warn(&mut hub, 1000).is_none());
}
