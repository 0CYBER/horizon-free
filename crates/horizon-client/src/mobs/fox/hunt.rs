use super::*;

/// `Fox.isPathClear`: six points along the way to the target, each with
/// nothing but replaceable blocks in the three above it.
fn path_clear(m: &Mob, w: &MobWorld, to: Vec3) -> bool {
    let (zdiff, xdiff) = (to.z - m.position.z, to.x - m.position.x);
    let slope = zdiff / xdiff;
    for i in 0..6 {
        let step = f64::from(i as f32 / 6.0);
        let z = if slope == 0.0 { 0.0 } else { zdiff * step };
        let x = if slope == 0.0 {
            xdiff * step
        } else {
            z / slope
        };
        for j in 1..4 {
            let at = [
                (m.position.x + x).floor() as i32,
                (m.position.y + f64::from(j)).floor() as i32,
                (m.position.z + z).floor() as i32,
            ];
            if !w.facts.get(w.world.block(at[0], at[1], at[2])).replaceable {
                return false;
            }
        }
    }
    true
}
fn signum(x: f64) -> f64 {
    if x > 0.0 {
        1.0
    } else if x < 0.0 {
        -1.0
    } else {
        0.0
    }
}

/// `Fox.FaceplantGoal`: stay put for 40 ticks with the nose in the snow.
#[derive(Clone, Debug)]
pub(super) struct Faceplant {
    pub(super) countdown: i32,
}
impl Goal for Faceplant {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK | JUMP
    }
    fn can_use(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        flag(m, FACEPLANTED)
    }
    fn can_continue(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        flag(m, FACEPLANTED) && self.countdown > 0
    }
    fn start(&mut self, _: &mut Mob, _: &mut Cx) {
        self.countdown = reduced(40);
    }
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        set_flag(m, FACEPLANTED, false);
    }
    fn tick(&mut self, _: &mut Mob, _: &mut Cx) {
        self.countdown -= 1;
    }
}

/// `Fox.StalkPreyGoal`: creep up on a chicken or rabbit more than 6 blocks
/// away, then crouch and keep still once it is within 6.
#[derive(Clone, Debug)]
pub(super) struct StalkPrey;
impl StalkPrey {
    fn look(m: &mut Mob, eye: [f64; 3]) {
        let (y, x) = (m.kind.max_head_y_rot, m.kind.max_head_x_rot);
        m.look_at_speed(eye, y, x);
    }
}
impl Goal for StalkPrey {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if flag(m, SLEEPING) {
            return false;
        }
        let Some(t) = m.target_info(cx.w) else {
            return false;
        };
        let stalkable = match m.ai.target {
            Some(Who::Mob(id)) => {
                cx.w.seen(id)
                    .is_some_and(|s| matches!(s.species, Species::Chicken | Species::Rabbit))
            }
            _ => false,
        };
        t.alive
            && stalkable
            && m.distance_sqr(t.position) > 36.0
            && !flag(m, CROUCHING | INTERESTED)
            && !m.ai.jumping
    }
    fn start(&mut self, m: &mut Mob, _: &mut Cx) {
        set_flag(m, SITTING | FACEPLANTED, false);
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        match m.target_info(cx.w) {
            Some(t) if path_clear(m, cx.w, t.position) => {
                set_flag(m, INTERESTED | CROUCHING, true);
                m.nav_stop();
                Self::look(m, [t.position.x, t.eye_y, t.position.z]);
            }
            _ => set_flag(m, INTERESTED | CROUCHING, false),
        }
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let Some(t) = m.target_info(cx.w) else { return };
        Self::look(m, [t.position.x, t.eye_y, t.position.z]);
        if m.distance_sqr(t.position) <= 36.0 {
            set_flag(m, INTERESTED | CROUCHING, true);
            m.nav_stop();
        } else {
            let at = [t.position.x, t.position.y, t.position.z];
            m.nav_move_to_entity(cx.w, at, 0, 1.5);
        }
    }
}

/// `Fox.FoxPounceGoal`: once fully crouched with a clear path, leap at the
/// target, tilt with the flight and bite when within 2 blocks, or end up with
/// the nose in snow.
#[derive(Clone, Debug)]
pub(super) struct Pounce;
impl Goal for Pounce {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | JUMP
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if !fully_crouched(m) {
            return false;
        }
        let Some(t) = m.target_info(cx.w).filter(|t| t.alive) else {
            return false;
        };
        let clear = path_clear(m, cx.w, t.position);
        if !clear {
            set_flag(m, CROUCHING | INTERESTED, false);
        }
        clear
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if !m.target_info(cx.w).is_some_and(|t| t.alive) {
            return false;
        }
        let yd = m.velocity.y;
        (yd * yd >= f64::from(0.05f32) || m.head_pitch.abs() >= 15.0 || !m.on_ground)
            && !flag(m, FACEPLANTED)
    }
    fn interruptable(&self) -> bool {
        false
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.ai.jumping = true;
        set_flag(m, POUNCING, true);
        set_flag(m, INTERESTED, false);
        if let Some(t) = m.target_info(cx.w) {
            m.look_at_speed([t.position.x, t.eye_y, t.position.z], 60.0, 30.0);
            let u = m.position.vector_to(t.position).normalize();
            m.velocity = m.velocity.add_vector(Vec3::new(u.x * 0.8, 0.9, u.z * 0.8));
        }
        m.nav_stop();
    }
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        set_flag(m, CROUCHING | INTERESTED | POUNCING, false);
        m.anim.v[CROUCH_AMOUNT] = 0.0;
        m.anim.vo[CROUCH_AMOUNT] = 0.0;
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let target = m.target_info(cx.w);
        if let Some(t) = &target {
            m.look_at_speed([t.position.x, t.eye_y, t.position.z], 60.0, 30.0);
        }
        if !flag(m, FACEPLANTED) {
            let v = m.velocity;
            if v.y * v.y < f64::from(0.03f32) && m.head_pitch != 0.0 {
                m.head_pitch += 0.2 * wrap(-m.head_pitch);
            } else {
                let horizontal = v.horizontal_distance();
                let bias = if m.ai.jumping && v.y > 0.0 { 6.5 } else { 1.0 };
                let y = v.y * bias;
                let len = (horizontal * horizontal + y * y).sqrt();
                if len > f64::from(1.0e-5f32) {
                    let pitch = signum(-y)
                        * jmath::acos(horizontal / len)
                        * f64::from(horizon_core::geometry::trig::RAD_TO_DEG);
                    m.head_pitch = (pitch as f32 % 360.0).clamp(-90.0, 90.0);
                }
            }
        }
        if let (Some(t), Some(who)) = (&target, m.ai.target)
            && m.distance_sqr(t.position) <= 4.0
        {
            crate::mobs::ai::do_hurt_target(m, who, cx);
        } else if m.head_pitch > 0.0
            && m.on_ground
            && m.velocity.y as f32 != 0.0
            && cx.w.block_name(
                m.position.x.floor() as i32,
                m.position.y.floor() as i32,
                m.position.z.floor() as i32,
            ) == "minecraft:snow"
        {
            m.head_pitch = 60.0;
            m.set_ai_target(cx.w, None);
            set_flag(m, FACEPLANTED, true);
        }
    }
}
