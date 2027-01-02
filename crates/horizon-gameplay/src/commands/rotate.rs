//! `/rotate`.
use super::entity::{EntityHost, EntityRef};
use super::host::R;
use horizon_client::{
    command::{Arg, Context},
    text::Text,
};

/// What `/rotate` needs from the game.
pub trait RotateHost: EntityHost {
    /// The entities of the `target` argument, without natural leash knots.
    fn rotate_targets(&mut self, ctx: &Context) -> R<Vec<EntityRef>>;
    /// The entities of the `facingEntity` argument.
    fn facing_entities(&mut self, ctx: &Context) -> R<Vec<EntityRef>>;
    /// The command source's rotation.
    fn source_rotation(&self) -> [f32; 2];
    /// The entity's own rotation: `getYRot`, `getXRot`.
    fn entity_rotation(&mut self, entity: EntityRef) -> [f32; 2];
    /// Whether the command source is anchored at its eyes.
    fn source_anchored_eyes(&self) -> bool;
    /// The entity's eye height above its position.
    fn entity_eye_height(&mut self, entity: EntityRef) -> f64;
    /// `Entity.lookAt`: yaw and pitch from `from` towards `to`.
    fn look_at(&self, from: [f64; 3], to: [f64; 3]) -> [f32; 2];
    /// `Entity.forceSetRotation`, not a teleport.
    fn set_rotation(&mut self, entity: EntityRef, rotation: [f32; 2]);
    /// The look-at packet of `/rotate facing`, for a player entity.
    fn send_player_look_at(
        &mut self,
        entity: EntityRef,
        from_eyes: bool,
        target: [f64; 3],
        facing: Option<(EntityRef, bool)>,
    );
    /// Sets the pitch of the player in place when the entity is that player.
    fn set_player_pitch(&mut self, entity: EntityRef, pitch: f32);
}

/// `RotateCommand.rotate` takes the entity's `own` rotation off a relative angle, and
/// `Entity.forceSetRotation` (`PositionMoveRotation.calculateAbsolute`) puts it back: both
/// round, so the last digits can change.
fn forced_rotation(angles: [f32; 2], relative: [bool; 2], own: [f32; 2]) -> [f32; 2] {
    std::array::from_fn(|i| {
        if relative[i] {
            own[i] + (angles[i] - own[i])
        } else {
            angles[i]
        }
    })
}
/// `/rotate <target> <rotation>|facing ...`.
pub fn rotate(host: &mut dyn RotateHost, ctx: &Context) -> R<i32> {
    let targets = host.rotate_targets(ctx)?;
    let Some(t) = targets.first().copied() else {
        return Ok(0);
    };
    let Some(pos) = host.entity_position(t) else {
        return Ok(0);
    };
    let mut look_at_target = None;
    let rot = if let Some(Arg::Coords(c)) = ctx.get("rotation") {
        // WorldCoordinates.getRotation: relative parts are offsets from the
        // command source's rotation.
        forced_rotation(
            c.rotation(host.source_rotation()),
            c.relative_rotation(),
            host.entity_rotation(t),
        )
    } else {
        let mut faced_entity = None;
        let to = if ctx.has("entity") {
            let faced = host.facing_entities(ctx)?;
            let Some(f) = faced.first().copied() else {
                return Ok(0);
            };
            let mut p = host.entity_position(f).unwrap_or(pos);
            let eyes = matches!(ctx.get("facingAnchor"), Some(Arg::Anchor(true)));
            if eyes {
                p[1] += host.entity_eye_height(f);
            }
            faced_entity = Some((f, eyes));
            p
        } else {
            host.position_arg(ctx, "facingLocation").unwrap_or(pos)
        };
        // LookAt.perform: Entity.lookAt from the source's anchor (the
        // feet, unless `anchored eyes`).
        let anchored_eyes = host.source_anchored_eyes();
        let eye = if anchored_eyes {
            host.entity_eye_height(t)
        } else {
            0.0
        };
        let from = [pos[0], pos[1] + eye, pos[2]];
        look_at_target = Some((anchored_eyes, to, faced_entity));
        host.look_at(from, to)
    };
    // RotateCommand: Entity.forceSetRotation, not a teleport.
    host.set_rotation(t, rot);
    if let Some((eyes, to, entity)) = look_at_target {
        host.send_player_look_at(t, eyes, to, entity);
    }
    host.set_player_pitch(t, rot[1].clamp(-90.0, 90.0));
    let name = host.entity_name(t);
    host.feedback(Text::translate("commands.rotate.success", &[name]));
    Ok(1)
}

#[cfg(test)]
mod tests {
    use super::forced_rotation;

    /// #28275: the angles vanilla 26.4.1 saves after `/rotate <entity> ~yaw ~pitch` from an
    /// unrotated source, for entities that looked elsewhere before.
    #[test]
    fn a_relative_angle_rounds_through_the_entitys_own_rotation() {
        for (own, yaw, expected) in [
            (-135.0, -52.774, -52.774002),
            (-135.0, -46.935, -46.934998),
            (-7.6293945e-6, -253.083, -253.08298),
            (89.999985, 47.138, 47.138),
        ] {
            assert_eq!(
                forced_rotation([yaw, 5.0], [true, false], [own, 30.0]),
                [expected, 5.0]
            );
            assert_eq!(
                forced_rotation([yaw, 5.0], [false; 2], [own, 30.0]),
                [yaw, 5.0]
            );
        }
    }
}
