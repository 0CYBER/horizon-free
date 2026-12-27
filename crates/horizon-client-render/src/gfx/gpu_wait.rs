//! Waiting for the GPU on OpenGL (#27670). There, wgpu's longest wait is about 2.1 s, "wait
//! indefinitely" included (`glow` takes the timeout as an `i32` of nanoseconds,
//! gfx-rs/wgpu#11136), and it holds the GL context for all of it, for which another thread
//! waits 1 s on Windows before it panics. Configuring or dropping a surface waits for the
//! GPU inside wgpu and panics when that wait ends early, so a slow GPU stopped the game.
//! The waits here go on in short slices instead.
use super::device::device_open_timeout;
use std::time::{Duration, Instant};

/// How long one OpenGL wait keeps the context from the other threads.
const SLICE: Duration = Duration::from_millis(100);

/// wgpu ends waits on this device early. (On the web none can block, and wgpu expects that.)
fn cut_short(device: &wgpu::Device) -> bool {
    !cfg!(target_arch = "wasm32") && device.adapter_info().backend == wgpu::Backend::Gl
}

/// Waits for `submission`, `timeout` at most. `None` waits for the newest one, on OpenGL also
/// for those made during the wait. Without a timeout it waits until the GPU is done, on OpenGL
/// for as long as a driver has to answer at the start (`device_open_timeout`): a dead OpenGL
/// driver reports no lost device.
pub(super) fn wait(
    device: &wgpu::Device,
    submission: Option<wgpu::SubmissionIndex>,
    timeout: Option<Duration>,
) -> Result<(), wgpu::PollError> {
    let poll = |timeout| {
        let submission_index = submission.clone();
        device
            .poll(wgpu::PollType::Wait {
                submission_index,
                timeout,
            })
            .map(drop)
    };
    if !cut_short(device) {
        return poll(timeout);
    }
    in_slices(timeout.unwrap_or_else(device_open_timeout), |slice| {
        poll(Some(slice))
    })
}

/// Before a surface used on `device` is configured again or dropped: the GPU finishes its
/// work, so that wgpu's own wait has nothing left to wait for. Other graphics APIs wait in
/// wgpu, as long as it takes. A driver that never finishes ends the game with a
/// crash report and the world saved, as one that hangs at the start does.
pub(super) fn before_surface_change(device: &wgpu::Device) {
    if cut_short(device) && wait(device, None, None).is_err() {
        let message = format!(
            "the graphics driver stopped answering: the GPU did not finish its work in {:?}. \
             Update your GPU driver and start again; if the GPU is only slow, set \
             HORIZON_DEVICE_OPEN_TIMEOUT to more seconds",
            device_open_timeout()
        );
        crate::crash::end_from_worker(message.clone());
        if !std::thread::panicking() {
            panic!("{message}");
        }
    }
}

/// `before_surface_change` when dropped. Put it where it drops before the surface.
pub(super) struct FinishOnDrop(pub Option<wgpu::Device>);

impl Drop for FinishOnDrop {
    fn drop(&mut self) {
        if let Some(device) = &self.0 {
            before_surface_change(device);
        }
    }
}

/// Repeats `wait`, given a slice's length, while it times out and `limit` isn't over.
pub(super) fn in_slices(
    limit: Duration,
    mut wait: impl FnMut(Duration) -> Result<(), wgpu::PollError>,
) -> Result<(), wgpu::PollError> {
    let started = Instant::now();
    loop {
        let left = limit.saturating_sub(started.elapsed());
        match wait(left.min(SLICE)) {
            // The pause lets threads waiting for the context have it, and keeps a driver whose
            // waits fail at once (wgpu reports that as a timeout too) from spinning.
            Err(wgpu::PollError::Timeout) if started.elapsed() < limit => {
                std::thread::sleep(Duration::from_millis(1));
            }
            done => return done,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slow_gpu_is_waited_for_and_a_dead_one_is_given_up() {
        let mut busy = 3;
        let slow = in_slices(Duration::from_secs(60), |_| {
            if busy == 0 {
                return Ok(());
            }
            busy -= 1;
            Err(wgpu::PollError::Timeout)
        });
        assert!(slow.is_ok());
        assert_eq!(busy, 0);

        let limit = Duration::from_millis(20);
        let started = Instant::now();
        let dead = in_slices(limit, |_| Err(wgpu::PollError::Timeout));
        assert!(matches!(dead, Err(wgpu::PollError::Timeout)));
        assert!(started.elapsed() >= limit);
    }
}
