//! The frame's commands finished, submitted and presented on a thread of their own.
//!
//! wgpu records a pass's commands lazily: `CommandEncoder::finish` validates and
//! encodes the whole frame (about 0.1 ms with the submit), work the window's thread
//! would otherwise wait for before building the next frame. The renderer hands the
//! frame's encoder to [`Queue::submit_later`] and goes on; every use of the queue
//! ([`Deref`]) first waits for that frame to be submitted, so writes, copies and
//! submissions keep the order they had on one thread.
use horizon_threads::message_wait::{SetOnDrop, Signal};
use std::ops::Deref;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

/// Whether frames go to the submit thread, unless `HORIZON_SUBMIT_THREAD` says (`0` off, `1` on):
/// on Linux and on Windows's Vulkan, where it was measured faster (+32% FPS in a CPU-bound view on
/// Linux, #5779; +50% in a window on Windows, #32451). On macOS's Metal it stalled: offscreen at
/// render distance 12, a tenth to a half of the frame rate with 20-180 ms p99 frames, against the
/// same binary without it. Windows's Direct3D 12 is not measured yet.
pub fn wanted() -> bool {
    wanted_for(wgpu::Backend::Vulkan)
}

/// Whether frames go to the submit thread for `backend`, unless `HORIZON_SUBMIT_THREAD` says
/// (`0` off, `1` on). Disabled by default on OpenGL because GL contexts are thread-local and
/// cannot safely submit or present from another thread.
pub fn wanted_for(backend: wgpu::Backend) -> bool {
    wanted_for_setting(
        backend,
        std::env::var("HORIZON_SUBMIT_THREAD").ok().as_deref(),
    )
}

fn wanted_for_setting(backend: wgpu::Backend, setting: Option<&str>) -> bool {
    match setting {
        Some("0") => false,
        Some("1") => true,
        _ if cfg!(target_os = "linux") => backend != wgpu::Backend::Gl,
        _ => cfg!(windows) && backend == wgpu::Backend::Vulkan,
    }
}

/// Work to start right after a frame's submission (a readback's `map_async`).
pub type AfterSubmit = Box<dyn FnOnce() + Send>;

/// A frame for the submit thread: its commands and, in a window, the surface to present.
pub struct Job {
    /// Command buffers submitted with the frame, ahead of `encoder`'s.
    pub head: Vec<wgpu::CommandBuffer>,
    pub encoder: wgpu::CommandEncoder,
    pub surface: Option<wgpu::SurfaceTexture>,
    pub after: Option<AfterSubmit>,
}

/// What goes to the submit thread: the frame, what is submitted ahead of it, and the device
/// whose scope catches the frame running out of video memory as it is finished.
struct Sent {
    job: Job,
    first: Option<wgpu::CommandBuffer>,
    device: Option<wgpu::Device>,
}

struct Thread {
    jobs: Option<mpsc::Sender<Sent>>,
    handle: Option<std::thread::JoinHandle<()>>,
    /// The thread is done with the frame `Queue::pending` stands for: the window's thread answers
    /// its present's messages until then.
    landed: Arc<Signal>,
}

/// What the submit thread sent back, once it is taken in by [`Queue::wait`].
struct Landing {
    done: mpsc::Receiver<Option<wgpu::SubmissionIndex>>,
    landed: Option<wgpu::SubmissionIndex>,
}

/// The device's queue, with frames submitted on the submit thread when it runs.
pub struct Queue {
    queue: wgpu::Queue,
    thread: Option<Thread>,
    /// A frame went to the submit thread and has not been waited for.
    pending: AtomicBool,
    landing: Mutex<Option<Landing>>,
    /// Nanoseconds the window's thread waited for the submit thread since the last
    /// [`take_waited`](Self::take_waited): the GPU or the display holding a frame back, not work.
    waited: AtomicU64,
    /// Nanoseconds the submit thread took for its last frame.
    worked: Arc<AtomicU64>,
    /// The submit thread gave a frame up (#13624) since the last [`take_lost`](Self::take_lost).
    lost: Arc<AtomicBool>,
    /// The section copies sent ahead of a frame did not land (#13624): see
    /// [`copies_lost`](Self::copies_lost).
    copies_lost: Arc<AtomicBool>,
}

impl Queue {
    /// The queue itself, without waiting for a frame on the submit thread: for writes into
    /// buffers no frame has used, which may land before or after it.
    pub(crate) fn unordered(&self) -> wgpu::Queue {
        self.queue.clone()
    }

    /// `threaded`: frames may go to a submit thread (the renderer asks [`wanted`]).
    pub fn new(queue: wgpu::Queue, threaded: bool) -> Self {
        let landed = threaded.then(Signal::new).flatten();
        if threaded && landed.is_none() {
            log::warn!("Horizon renderer: no event to wait for frames with; submitting in place");
        }
        Self::with_signal(queue, landed)
    }

    /// With a submit thread if there is a signal to wait for its frames with.
    fn with_signal(queue: wgpu::Queue, landed: Option<Signal>) -> Self {
        let mut this = Self {
            queue,
            thread: None,
            pending: AtomicBool::new(false),
            landing: Mutex::new(None),
            waited: AtomicU64::new(0),
            worked: Arc::default(),
            lost: Arc::new(AtomicBool::new(false)),
            copies_lost: Arc::new(AtomicBool::new(false)),
        };
        let Some(landed) = landed.map(Arc::new) else {
            return this;
        };
        let (jobs, job_rx) = mpsc::channel::<Sent>();
        let (done_tx, done) = mpsc::channel();
        let queue = this.queue.clone();
        let lost_frame = Arc::clone(&this.lost);
        let lost_copies = Arc::clone(&this.copies_lost);
        let worked = Arc::clone(&this.worked);
        let its_landed = Arc::clone(&landed);
        let spawned = std::thread::Builder::new()
            .name("Render submit".into())
            .spawn(move || {
                // However it ends, nobody waits for it any more.
                let _ended = SetOnDrop(&its_landed);
                for Sent { job, first, device } in job_rx {
                    let started = Instant::now();
                    let device = device.as_ref();
                    // What goes ahead of the frame is submitted on its own, so the frame running
                    // out of video memory does not take it along. Skip the error scope when no
                    // copies were staged ahead of the frame (steady-state frames).
                    let ahead = first.and_then(|first| {
                        out_of_memory(device, || {
                            queue.submit([first]);
                        })
                        .1
                    });
                    let (commands, lost) = out_of_memory(device, || job.encoder.finish());
                    // Given up where finishing it ran out of video memory (#13624), as its
                    // commands may hold what failed: its readbacks (`after`) still start, as one
                    // never started would hold its slot for good, its image is presented as wgpu
                    // clears an image nothing drew to, and the renderer is told (`take_lost`).
                    let commands = lost.is_none().then(|| {
                        let mut all = job.head;
                        all.push(commands);
                        all
                    });
                    let (submission, failed) =
                        out_of_memory(device, || queue.submit(commands.into_iter().flatten()));
                    if ahead.is_some() {
                        lost_copies.store(true, Ordering::Release);
                    }
                    if let Some(error) = ahead.or(lost).or(failed) {
                        super::frame_targets::warn_frame_lost(&error);
                        lost_frame.store(true, Ordering::Release);
                    }
                    if let Some(after) = job.after {
                        after();
                    }
                    if let Some(surface) = job.surface {
                        queue.present(surface);
                    }
                    let nanos = u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);
                    worked.store(nanos, Ordering::Relaxed);
                    if done_tx.send(submission).is_err() {
                        break;
                    }
                    its_landed.set();
                }
            });
        match spawned {
            Ok(handle) => {
                this.thread = Some(Thread {
                    jobs: Some(jobs),
                    handle: Some(handle),
                    landed,
                });
                *this.lock() = Some(Landing { done, landed: None });
            }
            Err(e) => log::warn!("Horizon renderer: no submit thread ({e}); submitting in place"),
        }
        this
    }
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Landing>> {
        self.landing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    /// Whether frames can go to the submit thread.
    pub fn threaded(&self) -> bool {
        self.thread.is_some()
    }
    /// Finish, submit and present the frame on the submit thread, then run its `after`;
    /// given back, with nothing done, when there is none.
    pub fn submit_later(&self, job: Job) -> Result<(), Box<Job>> {
        self.submit_frame(job, None, None).map_err(|(job, _)| job)
    }
    /// [`submit_later`](Self::submit_later), with `first` submitted ahead of the frame, and,
    /// given its `device`, the frame given up where finishing it runs out of video memory
    /// (#13624). Both are given back when there is no submit thread.
    pub fn submit_frame(
        &self,
        job: Job,
        first: Option<wgpu::CommandBuffer>,
        device: Option<&wgpu::Device>,
    ) -> Result<(), (Box<Job>, Option<wgpu::CommandBuffer>)> {
        let Some(thread) = &self.thread else {
            return Err((Box::new(job), first));
        };
        let Some(jobs) = &thread.jobs else {
            return Err((Box::new(job), first));
        };
        self.wait();
        let sent = Sent {
            job,
            first,
            device: device.cloned(),
        };
        thread.landed.reset();
        match jobs.send(sent) {
            Ok(()) => {
                self.pending.store(true, Ordering::Release);
                Ok(())
            }
            Err(mpsc::SendError(sent)) => {
                thread.landed.set();
                Err((Box::new(sent.job), sent.first))
            }
        }
    }
    /// Whether the submit thread gave a frame up since the last call (#13624): what it uploaded
    /// is uploaded again. Reliable once that frame is waited for ([`wait`](Self::wait)).
    pub fn take_lost(&self) -> bool {
        self.lost.swap(false, Ordering::Acquire)
    }
    /// Whether section copies the submit thread submitted ahead of a frame ran out of video
    /// memory (#13624). Their sections' old ranges are already released, so nothing can be
    /// drawn from them again: the renderer ends the game, as running out of memory did before.
    pub fn copies_lost(&self) -> bool {
        self.copies_lost.load(Ordering::Acquire)
    }
    /// Wait until the frame on the submit thread is submitted and presented.
    pub fn wait(&self) {
        if !self.pending.load(Ordering::Acquire) {
            return;
        }
        let started = Instant::now();
        // Before the lock: a message's answer may come back here.
        if let Some(thread) = &self.thread {
            thread.landed.answer_until_set();
        }
        let mut landing = self.lock();
        if !self.pending.load(Ordering::Acquire) {
            return;
        }
        if let Some(l) = landing.as_mut() {
            // A thread that died (a wgpu panic on it) panics here, as it would have in place.
            // Clear `pending` first, so the `Drop` that follows this panic does not wait
            // (and panic) a second time.
            let submission = match l.done.recv() {
                Ok(submission) => submission,
                Err(error) => {
                    self.pending.store(false, Ordering::Release);
                    panic!("Horizon renderer: the submit thread stopped: {error}");
                }
            };
            l.landed = submission;
            let nanos = u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);
            self.waited.fetch_add(nanos, Ordering::Relaxed);
        }
        self.pending.store(false, Ordering::Release);
    }
    /// How long the window's thread waited for the submit thread since the last call: in a
    /// GPU-bound view, the previous frame's submission and present hold up every use of the
    /// queue (uploads in the frame's first half too), and that is waiting, not the frame's work.
    pub fn take_waited(&self) -> Duration {
        Duration::from_nanos(self.waited.swap(0, Ordering::Relaxed))
    }
    /// How long the submit thread took to finish, submit and present its last frame.
    pub fn worked(&self) -> Duration {
        Duration::from_nanos(self.worked.load(Ordering::Relaxed))
    }
    /// The submission of the frame [`submit_later`](Self::submit_later) took, once it is
    /// made; `None` if it was taken already.
    pub fn landed(&self) -> Option<wgpu::SubmissionIndex> {
        self.wait();
        self.lock().as_mut().and_then(|l| l.landed.take())
    }
}

/// What `work` returns, and the out-of-memory error it ran into where `device` is given. Error
/// scopes are each thread's own, so the window's thread's do not see the submit thread's work.
fn out_of_memory<T>(
    device: Option<&wgpu::Device>,
    work: impl FnOnce() -> T,
) -> (T, Option<wgpu::Error>) {
    let Some(device) = device else {
        return (work(), None);
    };
    let scope = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    let value = work();
    (value, pollster::block_on(scope.pop()))
}

impl Deref for Queue {
    type Target = wgpu::Queue;
    fn deref(&self) -> &wgpu::Queue {
        self.wait();
        &self.queue
    }
}

impl Drop for Queue {
    fn drop(&mut self) {
        self.wait();
        if let Some(thread) = &mut self.thread {
            thread.jobs.take();
            if let Some(handle) = thread.handle.take() {
                let _ = handle.join();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
        crate::gfx::test_gpu::optional_device().map(|(_, device, queue)| (device, queue))
    }

    fn buffer(device: &wgpu::Device, usage: wgpu::BufferUsages) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 4,
            usage,
            mapped_at_creation: false,
        })
    }

    #[test]
    fn wanted_for_disables_opengl_by_default() {
        assert!(!wanted_for_setting(wgpu::Backend::Gl, None));
        assert!(!wanted_for_setting(wgpu::Backend::Gl, Some("0")));
        assert!(wanted_for_setting(wgpu::Backend::Gl, Some("1")));
        assert_eq!(
            wanted_for_setting(wgpu::Backend::Vulkan, None),
            cfg!(any(target_os = "linux", windows))
        );
        if cfg!(windows) {
            assert!(!wanted_for_setting(wgpu::Backend::Dx12, None));
        }
    }

    #[test]
    fn without_a_signal_frames_are_given_back_to_submit_in_place() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            return;
        };
        let queue = Queue::with_signal(queue, None);
        assert!(!queue.threaded());
        let job = Job {
            head: Vec::new(),
            encoder: device.create_command_encoder(&Default::default()),
            surface: None,
            after: None,
        };
        assert!(queue.submit_later(job).is_err());
    }

    #[test]
    fn what_goes_ahead_of_a_frame_on_the_thread_lands_before_it() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            return;
        };
        let queue = Queue::new(queue, true);
        use wgpu::BufferUsages as U;
        let source = buffer(&device, U::COPY_SRC | U::COPY_DST);
        let middle = buffer(&device, U::COPY_SRC | U::COPY_DST);
        let read = buffer(&device, U::MAP_READ | U::COPY_DST);
        queue.write_buffer(&source, 0, &[5, 6, 7, 8]);
        let mut first = device.create_command_encoder(&Default::default());
        first.copy_buffer_to_buffer(&source, 0, &middle, 0, 4);
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(&middle, 0, &read, 0, 4);
        let job = Job {
            head: Vec::new(),
            encoder,
            surface: None,
            after: None,
        };
        let sent = queue.submit_frame(job, Some(first.finish()), Some(&device));
        assert!(sent.is_ok());
        assert!(queue.landed().is_some());
        assert!(!queue.take_lost());
        read.slice(..)
            .map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        assert_eq!(*read.slice(..).get_mapped_range().unwrap(), [5, 6, 7, 8]);
    }

    #[test]
    fn a_device_lost_under_a_pending_frame_holds_nobody_up() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            return;
        };
        let (done, finished) = mpsc::channel();
        std::thread::spawn(move || {
            device.on_uncaptured_error(Arc::new(|_| {}));
            let queue = Queue::new(queue, true);
            let frame = || Job {
                head: Vec::new(),
                encoder: device.create_command_encoder(&Default::default()),
                surface: None,
                after: None,
            };
            let lost = device.clone();
            let mut losing = frame();
            losing.after = Some(Box::new(move || lost.destroy()));
            assert!(queue.submit_later(losing).is_ok());
            queue.wait();
            // The game may start another frame before it sees the loss, and quit with it pending.
            assert!(queue.submit_frame(frame(), None, Some(&device)).is_ok());
            drop(queue);
            done.send(()).unwrap();
        });
        finished
            .recv_timeout(Duration::from_secs(20))
            .expect("the window's thread never came back");
    }

    #[test]
    fn writes_after_a_frame_on_the_thread_land_after_it() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            return;
        };
        let queue = Queue::new(queue, true);
        assert!(queue.threaded());
        use wgpu::BufferUsages as U;
        let source = buffer(&device, U::COPY_SRC | U::COPY_DST);
        let copy = buffer(&device, U::COPY_SRC | U::COPY_DST);
        let read = buffer(&device, U::MAP_READ | U::COPY_DST);
        queue.write_buffer(&source, 0, &[1, 2, 3, 4]);
        for frame in 0..3u8 {
            // The frame copies `source`; the next frame's write must not reach that copy.
            let mut encoder = device.create_command_encoder(&Default::default());
            encoder.copy_buffer_to_buffer(&source, 0, &copy, 0, 4);
            let job = Job {
                head: Vec::new(),
                encoder,
                surface: None,
                after: None,
            };
            assert!(queue.submit_later(job).is_ok());
            queue.write_buffer(&source, 0, &[frame + 10; 4]);
            assert!(queue.landed().is_some(), "frame {frame} submitted");
            let mut encoder = device.create_command_encoder(&Default::default());
            encoder.copy_buffer_to_buffer(&copy, 0, &read, 0, 4);
            queue.submit([encoder.finish()]);
            read.slice(..)
                .map_async(wgpu::MapMode::Read, |r| r.unwrap());
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            let expected = if frame == 0 {
                [1, 2, 3, 4]
            } else {
                [frame + 9; 4]
            };
            assert_eq!(*read.slice(..).get_mapped_range().unwrap(), expected);
            read.unmap();
        }
    }
}
