use super::{FACES, Game, dist, yaw_pitch};
use horizon_client::Result;

impl Game<'_> {
    /// Aim at a face of `pos` the crosshair can reach; the face hit.
    pub(super) fn aim_block_impl(
        &mut self,
        pos: [i32; 3],
        face: Option<[i32; 3]>,
    ) -> Result<[i32; 3]> {
        let eye = self.eye_position().ok_or("no player")?;
        let centre = pos.map(|v| f64::from(v) + 0.5);
        let boxes = self.outline_boxes(pos);
        let mut targets: Vec<([f64; 6], [i32; 3])> = Vec::with_capacity(boxes.len() * 6);
        for b in &boxes {
            if let Some(f) = face {
                targets.push((*b, f));
            } else {
                for (_, f) in FACES {
                    targets.push((*b, f));
                }
            }
        }
        // Faces turned towards the eye first, nearest first.
        targets.sort_by(|(ba, fa), (bb, fb)| {
            dist(eye, aim_face_point(ba, *fa, 0.9))
                .total_cmp(&dist(eye, aim_face_point(bb, *fb, 0.9)))
        });
        // The first other block a ray stopped at, to name what is in the way.
        let mut in_the_way: Option<[i32; 3]> = None;
        for (b, f) in targets {
            for frac in [0.99, 0.9, 0.6, 0.0] {
                let point = aim_face_point(&b, f, frac);
                let (yaw, pitch) = yaw_pitch(eye, point);
                let dir = crate::game::view_vector(yaw, pitch);
                let hit = self.clip_ray(eye, dir, self.reach());
                if let Some(hit) = &hit
                    && hit.pos == pos
                    && (face.is_none() || hit.face == f)
                {
                    self.yaw = yaw;
                    self.pitch = pitch;
                    return Ok(hit.face);
                }
                if let Some(hit) = hit
                    && hit.pos != pos
                {
                    in_the_way.get_or_insert(hit.pos);
                }
            }
        }
        let d = dist(eye, centre);
        if d > self.reach() + 0.9 {
            return Err(format!(
                "block {pos:?} is {d:.1} blocks away, out of reach ({:.1}); goto it first",
                self.reach()
            )
            .into());
        }
        if let Some(p) = in_the_way {
            let name = &self
                .res
                .facts()
                .get(self.world.block(p[0], p[1], p[2]))
                .name;
            return Err(format!(
                "no face of block {pos:?} is visible from here: {name} at {p:?} is in the way"
            )
            .into());
        }
        Err(format!("no face of block {pos:?} is visible from here").into())
    }
}

/// Point inside outline box `b` towards face `f` at `frac` of half-extent.
fn aim_face_point(b: &[f64; 6], f: [i32; 3], frac: f64) -> [f64; 3] {
    [0, 1, 2].map(|i| {
        let mid = (b[i] + b[i + 3]) * 0.5;
        let half = (b[i + 3] - b[i]) * 0.5;
        mid + f64::from(f[i]) * half * frac
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aim_face_point_targets_thin_outline_boxes() {
        let carpet = [0.0, 101.0, 3.0, 1.0, 101.0625, 4.0];
        let p = aim_face_point(&carpet, [0, 1, 0], 0.9);
        assert!(p[1] > 101.0 && p[1] < 101.0625);
        let button = [3.3125, 101.375, 2.875, 3.6875, 101.625, 3.0];
        let q = aim_face_point(&button, [0, 0, -1], 0.9);
        assert!(q[2] > 2.875 && q[2] < 3.0);
        // Steep west ray to a top slab [0, 0.5, 0]..[1, 1, 1] from [-0.3, 2.62, 0.5]
        // enters x = 0 below y = 1.0 when sampling near the face (frac = 0.99).
        let top_slab = [0.0, 0.5, 0.0, 1.0, 1.0, 1.0];
        let west = aim_face_point(&top_slab, [-1, 0, 0], 0.99);
        let t_west = 0.3 / (west[0] - (-0.3));
        assert!(2.62 + t_west * (west[1] - 2.62) < 1.0);
    }
}
