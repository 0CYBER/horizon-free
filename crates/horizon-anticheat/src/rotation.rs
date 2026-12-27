//! Rotation / aim statistics check (`[anticheat.rotation]`, default `log_only`):
//! analyzes `(dyaw, dpitch)` deltas from `ClientTick` during combat for aimbot snapping
//! and unnatural constant-velocity / non-human angular patterns. Zero heap allocations.
use crate::RotationConfig;

const ROT_RING_CAP: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RotationFoul {
    pub mean_dyaw: f64,
    pub max_snap_deg: f64,
    pub gcd_anomaly: f64,
}

#[derive(Clone, Debug)]
pub struct RotationTracker {
    deltas: [(f32, f32); ROT_RING_CAP],
    head: usize,
    len: usize,
    last_sample_ms: Option<f64>,
}

impl Default for RotationTracker {
    fn default() -> Self {
        Self {
            deltas: [(0.0, 0.0); ROT_RING_CAP],
            head: 0,
            len: 0,
            last_sample_ms: None,
        }
    }
}

impl RotationTracker {
    /// Records one `(dyaw, dpitch)` sample in degrees. Fast-path returns `None` when not in
    /// combat or when rotation delta is negligible.
    pub fn record(
        &mut self,
        dyaw: f32,
        dpitch: f32,
        now_ms: f64,
        in_combat: bool,
        cfg: &RotationConfig,
    ) -> Option<RotationFoul> {
        if !in_combat {
            self.head = 0;
            self.len = 0;
            self.last_sample_ms = None;
            return None;
        }
        if !dyaw.is_finite() || !dpitch.is_finite() || !now_ms.is_finite() {
            return None;
        }
        if self
            .last_sample_ms
            .is_some_and(|prev| now_ms - prev > 2000.0 || now_ms < prev)
        {
            self.head = 0;
            self.len = 0;
        }
        let dyaw = wrap_angle_delta(dyaw);
        let dpitch = dpitch.clamp(-180.0, 180.0);
        // Fast-path: ignore tiny idle jitter without extending the gap-guard timestamp.
        if dyaw.abs() < 0.05 && dpitch.abs() < 0.05 {
            return None;
        }
        self.last_sample_ms = Some(now_ms);
        if self.len < ROT_RING_CAP {
            let idx = (self.head + self.len) % ROT_RING_CAP;
            self.deltas[idx] = (dyaw, dpitch);
            self.len += 1;
        } else {
            self.deltas[self.head] = (dyaw, dpitch);
            self.head = (self.head + 1) % ROT_RING_CAP;
        }
        if self.len < 8 {
            return None;
        }

        // Slow-path: check snap-and-return reversals and near-zero-variance constant sweeps.
        let mut sum_abs = 0.0_f64;
        let mut max_snap = 0.0_f64;
        let mut snap_reversals = 0u32;
        let mut prev_yaw = 0.0_f32;
        let mut accel_sum = 0.0_f64;
        let mut accel_sq_sum = 0.0_f64;
        let mut non_trivial = 0u32;

        for k in 0..self.len {
            let (y, _p) = self.deltas[(self.head + k) % ROT_RING_CAP];
            let ay = f64::from(y.abs());
            sum_abs += ay;
            if ay > max_snap {
                max_snap = ay;
            }
            if k > 0 {
                if y.abs() >= cfg.snap_deg as f32
                    && prev_yaw.abs() >= cfg.snap_deg as f32
                    && y.signum() != prev_yaw.signum()
                {
                    snap_reversals += 1;
                }
                let accel = f64::from((y - prev_yaw).abs());
                if ay > 5.0 {
                    non_trivial += 1;
                    accel_sum += accel;
                    accel_sq_sum += accel * accel;
                }
            }
            prev_yaw = y;
        }

        let mean_dyaw = sum_abs / self.len as f64;
        let accel_var = if non_trivial >= 6 {
            let m = accel_sum / f64::from(non_trivial);
            (accel_sq_sum / f64::from(non_trivial) - m * m).max(0.0)
        } else {
            100.0
        };
        let gcd_anomaly = if accel_var < 0.05 && mean_dyaw > 8.0 {
            1.0 - (accel_var / 0.05)
        } else {
            0.0
        };

        if snap_reversals >= 2 || gcd_anomaly >= 0.85 {
            self.len = 0;
            self.head = 0;
            return Some(RotationFoul {
                mean_dyaw,
                max_snap_deg: max_snap,
                gcd_anomaly,
            });
        }
        None
    }
}

fn wrap_angle_delta(d: f32) -> f32 {
    let mut a = d % 360.0;
    if a > 180.0 {
        a -= 360.0;
    } else if a < -180.0 {
        a += 360.0;
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normal_human_aim_is_never_flagged() {
        let cfg = RotationConfig::default();
        let mut tracker = RotationTracker::default();
        let human = [
            (4.2, 1.1),
            (7.8, -0.5),
            (3.1, 0.8),
            (11.4, -1.2),
            (2.0, 0.3),
            (-5.4, 0.9),
            (6.7, -0.4),
            (1.9, 0.2),
            (-3.2, 0.6),
            (8.5, -1.0),
        ];
        for (idx, (dy, dp)) in human.into_iter().enumerate() {
            assert_eq!(tracker.record(dy, dp, idx as f64 * 50.0, true, &cfg), None);
        }
    }

    #[test]
    fn robotic_snap_reversals_are_caught() {
        let cfg = RotationConfig::default();
        let mut tracker = RotationTracker::default();
        let mut caught = false;
        for i in 0..12 {
            let dy = if i % 2 == 0 { 110.0 } else { -110.0 };
            if tracker
                .record(dy, 0.0, i as f64 * 50.0, true, &cfg)
                .is_some()
            {
                caught = true;
            }
        }
        assert!(caught);
    }
}
