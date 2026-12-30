//! Applying the output a renderer resolves (`output::resolve_output`). Each observation of the
//! settings, the destination's capabilities and the display resolves one candidate. One that
//! changes only values (the luminance, the UI brightness, what the display reports) updates
//! them in place. Another encoding or frame is built and the swapchain configured for it before
//! the snapshot says so. One that fails is never published as active, and is not tried again
//! until the request, the capabilities or the surface change. Auto keeps HDR on through a
//! moment's loss of the display's report ([`auto_grace`]).
use super::{DisplayReading, DisplayWatch, Renderer, hdr, output};
use crate::graphics::HdrMode;
use output::{EffectiveOutput, FrameRequest, OutputCapabilities};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant};

/// What an output's resources are made for: the encoding presented and the frame.
type Key = (Option<hdr::Output>, output::FrameConfiguration);
fn key(output: &EffectiveOutput) -> Key {
    (output.encoding, output.frame)
}

/// An output whose resources or swapchain configuration failed, with the capabilities it
/// failed on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Rejected {
    key: Key,
    caps: OutputCapabilities,
}

/// What applying an output changes in a renderer.
trait Present {
    /// Builds what `output` presents and configures the swapchain for it, then swaps the new
    /// resources in. On an error the resources stay as they were, and the swapchain may be
    /// configured for neither output.
    fn present(&mut self, output: &EffectiveOutput) -> std::result::Result<(), String>;
    /// Presents SDR whatever happens: a swapchain that doesn't configure now is configured
    /// again before the next frame (`surface_unconfigured`).
    fn present_sdr(&mut self);
}

/// The snapshot to publish for `candidate` after `applied`, on `caps`. The same resources
/// take the candidate's values as they are. Other ones are presented first and published only
/// once that worked. On a failure the output applied stays where it presents again, else
/// SDR, and the failed one is kept in `rejected` until the candidate's resources or the
/// capabilities change.
fn commit(
    target: &mut impl Present,
    applied: &EffectiveOutput,
    candidate: EffectiveOutput,
    caps: OutputCapabilities,
    rejected: &mut Option<Rejected>,
) -> EffectiveOutput {
    let wanted = key(&candidate);
    if rejected.is_some_and(|r| r.key != wanted || r.caps != caps) {
        *rejected = None;
    }
    if wanted == key(applied) {
        return candidate;
    }
    let kept = EffectiveOutput {
        encoding: applied.encoding,
        ..candidate
    };
    if rejected.is_some() {
        return kept;
    }
    let Err(e) = target.present(&candidate) else {
        return candidate;
    };
    log::warn!(
        "Horizon renderer: {} could not be presented ({e}); keeping {}",
        name(candidate.encoding),
        name(applied.encoding)
    );
    *rejected = Some(Rejected { key: wanted, caps });
    if target.present(&kept).is_ok() {
        return kept;
    }
    log::warn!(
        "Horizon renderer: {} no longer presents; SDR",
        name(kept.encoding)
    );
    target.present_sdr();
    EffectiveOutput {
        encoding: None,
        ..candidate
    }
}

fn name(encoding: Option<hdr::Output>) -> &'static str {
    encoding.map_or("SDR", hdr::Output::name)
}

/// The swapchain's configuration for `encoding`: `config` (what every pipeline draws in), or
/// HDR10 or scRGB, which HDR output's last pass draws, or frame generation's present thread
/// copies to where the surface takes copies.
pub(super) fn surface_config(
    config: &wgpu::SurfaceConfiguration,
    encoding: Option<hdr::Output>,
) -> wgpu::SurfaceConfiguration {
    let mut config = config.clone();
    if let Some(output) = encoding {
        config.format = output.format();
        config.view_formats = vec![output.format()];
        config.color_space = output.color_space();
        config.usage =
            wgpu::TextureUsages::RENDER_ATTACHMENT | config.usage & wgpu::TextureUsages::COPY_DST;
    }
    config
}

/// Frames the swapchain may hold ahead of the display (its images, less one). Fifo shows
/// every frame in order, so each extra image is a frame of input lag: it keeps 2. Mailbox
/// and Immediate always show the newest frame, so extra images cost only memory — but only
/// the compositor that scans the game's frames out directly needs them (fullscreen on GNOME
/// Wayland, `direct_scanout`): it hands images back only at the display's refresh, so with
/// 2 frames ahead the game drew one frame per refresh even with VSync off, with 3 two, with
/// 6 up to five. Elsewhere the presenter hands images back as frames complete, and 6 ahead
/// only piles submissions on the GPU: on Windows Vulkan an Intel integrated GPU lost its
/// device repeatedly above 100 FPS with Immediate (#23086), so every mode keeps 2 there.
pub(super) fn frame_latency(mode: wgpu::PresentMode, direct_scanout: bool) -> u32 {
    match mode {
        wgpu::PresentMode::Mailbox | wgpu::PresentMode::Immediate if direct_scanout => 6,
        _ => 2,
    }
}

/// How long Auto keeps HDR on once the display stops reporting it. A fixed window that
/// coalesces the report's churn as a display wakes or the window moves to another one; not a
/// measured sleep/wake time.
const AUTO_OFF_DELAY: Duration = Duration::from_millis(500);

/// The display's report `update_output` resolves Auto with at `now`. While Auto presents HDR
/// and the surface still offers that encoding, a report that turns false or unknown starts
/// the timer `since`, once, and HDR stays on at the values last applied until it has held
/// for [`AUTO_OFF_DELAY`]; a positive report before then clears it. Off and On, a changed
/// offer, and entering HDR take `raw` at once.
fn auto_grace(
    now: Instant,
    mode: HdrMode,
    offered: Option<hdr::Output>,
    raw: DisplayReading,
    applied: &EffectiveOutput,
    since: &mut Option<Instant>,
) -> DisplayReading {
    let lost = mode == HdrMode::Auto
        && applied.encoding.is_some()
        && offered == applied.encoding
        && raw.hdr != Some(true);
    if !lost {
        if since.take().is_some() && raw.hdr == Some(true) {
            log::info!("Horizon renderer: the display reports HDR again; HDR stays on");
        }
    } else if since.is_none() {
        log::info!(
            "Horizon renderer: the display stopped reporting HDR; Auto keeps it on for {} ms",
            AUTO_OFF_DELAY.as_millis()
        );
        *since = Some(now);
    } else if grace_over(*since, now) {
        *since = None;
    }
    graced(*since, raw, applied)
}

fn grace_over(since: Option<Instant>, now: Instant) -> bool {
    since.is_some_and(|since| now.saturating_duration_since(since) >= AUTO_OFF_DELAY)
}

/// What the display reports as the output takes it: during Auto's grace (`since`), HDR at the
/// luminance `applied` was resolved with; `raw` otherwise.
fn graced(
    since: Option<Instant>,
    raw: DisplayReading,
    applied: &EffectiveOutput,
) -> DisplayReading {
    match since {
        Some(_) => DisplayReading {
            luminance: applied.reported,
            primaries: applied.primaries,
            hdr: Some(true),
            ..raw
        },
        None => raw,
    }
}

/// Whether the output resolves again at `now`: a due poll (`read`, with the surface's
/// `offer`; on Wayland, an event) changed `reading` or `caps`, or Auto's grace `since` is
/// over. Its end reads the display once more first, however long until the next poll, unless
/// a read since the deadline did (the last read is a `DISPLAY_POLL` before the next). With a
/// reader thread, a poll takes what it handed over instead and reads nothing; only the end of
/// the grace reads here.
fn poll_display(
    watch: Option<&mut DisplayWatch>,
    reading: &mut DisplayReading,
    caps: &mut OutputCapabilities,
    since: Option<Instant>,
    now: Instant,
    read: impl FnOnce() -> DisplayReading,
    offer: impl FnOnce() -> Option<Option<hdr::Output>>,
) -> bool {
    let over = grace_over(since, now);
    let Some(watch) = watch else {
        return over;
    };
    let mut at_once = false;
    if let (Some(since), Some(next)) = (since.filter(|_| over), &mut watch.polled)
        && *next < since + AUTO_OFF_DELAY + super::DISPLAY_POLL
    {
        *next = now;
        at_once = true;
    }
    if !at_once && let Some(reader) = &watch.reader {
        let Some((read, offered, _)) = reader.latest() else {
            return over;
        };
        watch.polled = Some(now + super::DISPLAY_POLL);
        if read != *reading {
            super::log_os_reported(read.luminance);
        }
        return observe(reading, caps, read, offered) || over;
    }
    let Some(read) = watch.poll(*reading, now, read) else {
        return over;
    };
    let offered = offer_fresh(Some(watch), offer);
    observe(reading, caps, read, offered) || over
}

/// What the surface offers now (`offer`), read on the render thread after any display read
/// there. A reading the reader thread started before this returns may hold the old offer, and
/// is dropped (`DisplayReader::read_fresh`).
fn offer_fresh(
    watch: Option<&mut DisplayWatch>,
    offer: impl FnOnce() -> Option<Option<hdr::Output>>,
) -> Option<Option<hdr::Output>> {
    let offered = offer();
    if let Some(reader) = watch.and_then(|watch| watch.reader.as_mut()) {
        reader.read_fresh(Instant::now());
    }
    offered
}

/// What a [`DisplayReader`] hands over at each read: the display's report, the surface's
/// offer and when the read started.
type Handed = (DisplayReading, Option<Option<hdr::Output>>, Instant);

/// Vulkan wants a surface's host access externally synchronized while a swapchain is made
/// for it: the reader's capability query and a configure (`Renderer::configure`) never overlap.
pub(super) static SURFACE_QUERY: Mutex<()> = Mutex::new(());

/// Reads a polled display every `DISPLAY_POLL` on a thread of its own and hands the reading
/// over: DXGI's walk and the surface's capabilities stalled the render thread 3-7 ms at each
/// poll (#18535). It holds the surface, so it ends (dropped) before the renderer lets that go.
pub(super) struct DisplayReader {
    handed: mpsc::Receiver<Handed>,
    /// Dropped to end the thread at once.
    stop: Option<mpsc::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
    /// When the last read the render thread made itself finished (`read_fresh`).
    fresh: Option<Instant>,
}

impl DisplayReader {
    /// `None` on macOS, where AppKit answers on the main thread only.
    fn start(surface: &Arc<wgpu::Surface<'static>>, adapter: &wgpu::Adapter) -> Option<Self> {
        if cfg!(target_os = "macos") {
            return None;
        }
        let (send, handed) = mpsc::channel();
        let (stop, stopped) = mpsc::channel::<()>();
        let (surface, adapter) = (Arc::clone(surface), adapter.clone());
        let thread = std::thread::Builder::new()
            .name("Display watch".into())
            .spawn(move || {
                while stopped.recv_timeout(super::DISPLAY_POLL)
                    == Err(mpsc::RecvTimeoutError::Timeout)
                {
                    let started = Instant::now();
                    let reading = DisplayReading::read(Some(&*surface), &adapter);
                    let offered = {
                        let _configure =
                            SURFACE_QUERY.lock().unwrap_or_else(PoisonError::into_inner);
                        offer(Some(&*surface), &adapter)
                    };
                    if send.send((reading, offered, started)).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Self {
            handed,
            stop: Some(stop),
            thread: Some(thread),
            fresh: None,
        })
    }

    /// The newest reading handed over since the last call, of those that started after the
    /// last fresh read: one already running then may be handed over after it, but is older.
    fn latest(&self) -> Option<Handed> {
        let fresh = self.fresh;
        self.handed
            .try_iter()
            .filter(|(.., started)| fresh.is_none_or(|fresh| *started >= fresh))
            .last()
    }

    /// The render thread read the display itself, finishing at `finished`.
    fn read_fresh(&mut self, finished: Instant) {
        self.fresh = Some(finished);
    }
}

impl Drop for DisplayReader {
    fn drop(&mut self) {
        self.stop = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// What `surface` offers now (`None` offscreen): Vulkan's offered formats can change with
/// desktop HDR or the window's output, and a display can offer the other encoding.
fn offer(surface: Option<&wgpu::Surface>, adapter: &wgpu::Adapter) -> Option<Option<hdr::Output>> {
    Some(hdr::output(&surface?.get_capabilities(adapter)))
}

/// Takes what a due poll read into `reading` and `caps`: the display's report `now`, and what
/// the surface offers (`offer`, `None` without a surface). Whether either changed, the offer
/// alone included.
fn observe(
    reading: &mut DisplayReading,
    caps: &mut OutputCapabilities,
    now: DisplayReading,
    offer: Option<Option<hdr::Output>>,
) -> bool {
    let before = (*reading, caps.hdr);
    *reading = now;
    if let Some(offer) = offer {
        caps.hdr = offer;
    }
    before != (*reading, caps.hdr)
}

/// A renderer applying an output, with the marker its HDR output's start writes.
struct Applying<'a> {
    renderer: &'a mut Renderer,
    marker: &'a std::path::Path,
}

impl Present for Applying<'_> {
    fn present(&mut self, output: &EffectiveOutput) -> std::result::Result<(), String> {
        let r = &mut *self.renderer;
        let current = r.hdr.as_ref().map(|hdr| hdr.output);
        let switching = output.encoding.is_some_and(|e| current != Some(e));
        // If the game dies before HDR output shows a frame, its pipelines' build included, the
        // marker is still there at the next start, which then holds HDR output back on this
        // driver.
        if output.encoding.is_none() || switching {
            r.mark_hdr_start(output.encoding.is_some(), self.marker);
        }
        let built = match output.encoding {
            Some(encoding) if switching => Some(r.build_hdr(encoding, output)?),
            _ => None,
        };
        if let Some(surface) = &r.surface {
            r.frame_gen.stop_to_configure();
            if r.frame_gen.surface_busy() {
                r.surface_unconfigured = true;
            } else {
                // The submit thread may still present to the old swapchain.
                r.queue.wait();
                let hdr = built.as_ref().or(r.hdr.as_ref());
                let configured = Renderer::configure(
                    &r.device,
                    surface,
                    &surface_config(&r.config, output.encoding),
                    hdr.filter(|_| output.encoding.is_some()),
                    r.on_wayland(),
                    &r.device_lost,
                );
                r.frame_gen.refused = configured.is_err();
                configured?;
                r.surface_configured();
            }
        }
        if output.encoding.is_none() {
            r.hdr = None;
        } else if built.is_some() {
            r.hdr = built;
        }
        Ok(())
    }

    fn present_sdr(&mut self) {
        self.renderer.present_sdr();
    }
}

/// Whether a swapchain that did not configure for HDR output's `presented` encoding goes SDR in
/// the same frame: the surface, read again, offers no HDR (the window is now on a display
/// without it). Offered the other encoding, the next frame's output moves to that one and
/// keeps HDR output's tuning (`Hdr::retargeted`). An SDR swapchain that fails tries nothing more.
fn sdr_at_once(presented: Option<hdr::Output>, offered: Option<Option<hdr::Output>>) -> bool {
    presented.is_some() && offered == Some(None)
}

/// The output published once HDR output's swapchain did not configure for `applied` and the
/// surface, read again, `offered` this. SDR at once (`sdr_at_once`): `present_sdr`, and the
/// snapshot says SDR on the same frame, so HDR output, the snapshot and the swapchain agree
/// before the next frame (which configures nothing more). Else `applied` as it was.
fn refused(
    applied: EffectiveOutput,
    offered: Option<Option<hdr::Output>>,
    present_sdr: impl FnOnce(),
) -> EffectiveOutput {
    if !sdr_at_once(applied.encoding, offered) {
        return applied;
    }
    present_sdr();
    EffectiveOutput {
        encoding: None,
        ..applied
    }
}

impl Renderer {
    fn present_sdr(&mut self) {
        self.hdr = None;
        self.drop_hdr_marker();
        if let Some(surface) = &self.surface {
            self.frame_gen.stop_to_configure();
            if self.frame_gen.surface_busy() {
                self.surface_unconfigured = true;
                return;
            }
            self.queue.wait();
            self.surface_unconfigured = Self::configure(
                &self.device,
                surface,
                &self.config,
                None,
                self.on_wayland(),
                &self.device_lost,
            )
            .is_err();
            if !self.surface_unconfigured {
                self.surface_configured();
            }
        }
    }

    /// After the window surface did not configure: what it offers now, where HDR output
    /// presents an encoding the surface may no longer offer. The output resolves again at the
    /// next frame rather than at the next display poll, up to `DISPLAY_POLL` of skipped frames
    /// later (#18536); with no HDR offered, SDR is configured already.
    pub(super) fn surface_refused(&mut self) {
        let presented = self.hdr.as_ref().map(|hdr| hdr.output);
        if presented.is_none() {
            return;
        }
        let (surface, adapter) = (self.surface.as_deref(), &self.adapter);
        let offered = offer_fresh(self.display.as_mut(), || offer(surface, adapter));
        if offered.is_none_or(|offered| offered == presented) {
            return;
        }
        self.output_caps.hdr = offered.flatten();
        self.display_fresh = true;
        let applied = self.output;
        self.output = refused(applied, offered, || {
            log::info!("Horizon renderer: the window surface offers no HDR now; SDR");
            self.present_sdr();
        });
    }

    /// HDR output presenting `encoding` for `output`, made apart from the one presented: from
    /// it where there is one, keeping the player's tuning (`Hdr::retargeted`). An error is
    /// the device's, caught here rather than left for the next frame.
    fn build_hdr(
        &self,
        encoding: hdr::Output,
        output: &EffectiveOutput,
    ) -> std::result::Result<hdr::Hdr, String> {
        let validation = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let memory = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let mut hdr = match &self.hdr {
            Some(hdr) => hdr.retargeted(&self.device, &self.queue, encoding),
            None => {
                let mut hdr = hdr::Hdr::new(
                    &self.device,
                    &self.queue,
                    output.frame.format,
                    encoding,
                    output.frame.hud_layer,
                );
                hdr.look = self.hdr_lighting_setting;
                hdr
            }
        };
        let memory = pollster::block_on(memory.pop());
        if let Some(e) = memory.or(pollster::block_on(validation.pop())) {
            return Err(e.to_string());
        }
        // The metadata the swapchain's configuration sends.
        [hdr.paper_white, hdr.peak, hdr.black] = output.nits;
        hdr.reference_80 = self.hdr_reference_80();
        hdr.ui = output.ui_brightness;
        hdr.gamut = output.boost();
        Ok(hdr)
    }

    /// HDR output (Horizon setting) as `settings` ask for it on this renderer's frame
    /// (`output::resolve_output`): HDR10 or scRGB at paper white, the world's highlights
    /// expanded up to the peak. Off where the surface can't present it. Offscreen
    /// (`hdr::offscreen_output`) the frame is drawn the same and its HDR screenshot taken,
    /// but nothing is presented, and Auto takes its defaults: no display reports.
    pub fn update_output(
        &mut self,
        settings: &crate::graphics::Graphics,
        marker: &std::path::Path,
    ) {
        self.set_ray_tracing(settings.ray_tracing);
        let now = Instant::now();
        self.watch_hdr(settings.hdr);
        // Auto's grace ends on a fresh read, also where a settings change comes before the
        // frame's `display_changed`.
        if grace_over(self.auto_off_since, now) {
            self.read_display(now);
        }
        self.hold_hdr_back(settings);
        let reading = auto_grace(
            now,
            settings.hdr,
            self.output_caps.hdr,
            self.reading,
            &self.output,
            &mut self.auto_off_since,
        );
        let candidate = output::resolve_output(
            settings,
            self.output_caps,
            reading,
            self.output.frame,
            self.surface.is_some() || self.offscreen.is_some(),
        );
        let (applied, caps) = (self.output, self.output_caps);
        let mut rejected = self.output_rejected.take();
        let renderer = &mut Applying {
            renderer: self,
            marker,
        };
        let next = commit(renderer, &applied, candidate, caps, &mut rejected);
        self.output_rejected = rejected;
        let [paper_white, peak, black] = next.nits;
        if next.encoding != applied.encoding {
            match next.encoding {
                Some(output) => log::info!(
                    "Horizon renderer: HDR on: {} ({:?}), {paper_white}/{peak} nits",
                    output.name(),
                    output.format()
                ),
                None => log::info!("Horizon renderer: HDR off"),
            }
            self.measure_emission();
        }
        if let Some(hdr) = &mut self.hdr {
            hdr.ui = next.ui_brightness;
            hdr.gamut = next.boost();
            if (hdr.paper_white, hdr.peak, hdr.black) != (paper_white, peak, black) {
                (hdr.paper_white, hdr.peak, hdr.black) = (paper_white, peak, black);
                self.send_hdr_metadata();
            }
        }
        self.output = next;
    }

    /// Follows the selected mode even when Auto currently wants SDR. Off never asks
    /// the system about the display; selecting On or Auto starts a fresh watch.
    fn watch_hdr(&mut self, mode: crate::graphics::HdrMode) {
        if mode == crate::graphics::HdrMode::Off {
            self.display = None;
            self.display_fresh = false;
            self.reading.stop_watching();
            self.follow_reference_80();
        } else if self.display.is_none()
            && let Some(window) = &self.window
        {
            let (watch, now) = DisplayWatch::new(window, self.surface.as_deref(), &self.adapter);
            self.display = Some(watch);
            self.start_display_reader();
            let offer = offer(self.surface.as_deref(), &self.adapter);
            self.output_caps.hdr = offer.unwrap_or(self.output_caps.hdr);
            self.reading = now;
            self.display_fresh = true;
            self.follow_reference_80();
        }
    }

    /// Whether an scRGB swapchain's reference white is 80 nits (`hdr::surface_scale`): on
    /// Wayland, for the drivers that set no luminances (`hdr::scrgb_reference_80`).
    fn hdr_reference_80(&self) -> bool {
        self.display.as_ref().is_some_and(DisplayWatch::wayland) && {
            let info = self.adapter.get_info();
            hdr::scrgb_reference_80(info.vendor, &info.driver)
        }
    }
    /// Keeps HDR output's `reference_80` right when the watch starts or stops, and sends the
    /// metadata again on its scale.
    fn follow_reference_80(&mut self) {
        let reference_80 = self.hdr_reference_80();
        if let Some(hdr) = &mut self.hdr
            && hdr.reference_80 != reference_80
        {
            hdr.reference_80 = reference_80;
            self.send_hdr_metadata();
        }
    }

    /// Whether this renderer's frame is the one a renderer made now would draw in
    /// (`requested_frame`). The game makes the renderer again when it
    /// isn't (docs/design/hdr-linear-light.md, "When it changes"), and the new one
    /// takes this one's world (`take_world`).
    pub fn frame_follows(
        &self,
        settings: &crate::graphics::Graphics,
        request: FrameRequest,
    ) -> bool {
        self.requested_frame(settings, request) == self.output.frame
    }
    /// The frame a renderer made now would draw in (`output::resolve_frame`) for `settings`
    /// and the pack's `request`, with what this renderer's destination offers and its display
    /// reports.
    pub fn requested_frame(
        &self,
        settings: &crate::graphics::Graphics,
        request: FrameRequest,
    ) -> output::FrameConfiguration {
        output::resolve_frame(
            settings,
            request,
            self.caps_for(settings),
            graced(self.auto_off_since, self.reading, &self.output),
            self.config.format,
        )
    }

    /// The swapchain's configuration: `config` (what every pipeline draws in), or
    /// HDR10 or scRGB while HDR output is on.
    pub(super) fn surface_config(&self) -> wgpu::SurfaceConfiguration {
        surface_config(&self.config, self.hdr.as_ref().map(|hdr| hdr.output))
    }

    /// After a new window surface: what it offers, and an output that failed on the old one
    /// may be tried again. The settings apply again.
    pub(super) fn surface_recreated(&mut self) {
        let offer = offer(self.surface.as_deref(), &self.adapter);
        self.output_caps.hdr = offer.unwrap_or(self.output_caps.hdr);
        self.display_fresh = true;
        self.output_rejected = None;
        self.start_display_reader();
    }

    /// A polled display's reads move to a thread for the window surface there is now
    /// (`DisplayReader`), replacing the one there was.
    fn start_display_reader(&mut self) {
        if let Some(watch) = &mut self.display
            && watch.polled.is_some()
        {
            watch.reader = None;
            watch.reader = self
                .surface
                .as_ref()
                .and_then(|s| DisplayReader::start(s, &self.adapter));
        }
    }

    /// Ends the display reader's thread, which holds the surface: before the surface is
    /// handed over or made again.
    pub(super) fn stop_display_reader(&mut self) {
        if let Some(watch) = &mut self.display {
            watch.reader = None;
        }
    }

    /// Whether what the system reports for the display, or what the surface offers, changed
    /// (another output, the player recalibrating the desktop, desktop HDR offering the other
    /// encoding): the settings' Auto values and the output follow it then, so apply them
    /// again. Each due poll reads the surface's capabilities as well, even when the display
    /// reports the same. So does the end of Auto's grace (`auto_grace`), with or without a
    /// poll or an event then.
    pub fn display_changed(&mut self) -> bool {
        super::flush_display_log();
        if std::mem::take(&mut self.display_fresh) {
            return true;
        }
        self.read_display(Instant::now())
    }

    /// The display read where a poll is due or Auto's grace is over (`poll_display`).
    fn read_display(&mut self, now: Instant) -> bool {
        let (surface, adapter) = (self.surface.as_deref(), &self.adapter);
        poll_display(
            self.display.as_mut(),
            &mut self.reading,
            &mut self.output_caps,
            self.auto_off_since,
            now,
            || DisplayReading::read(surface, adapter),
            || offer(surface, adapter),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graphics::{Graphics, HdrMode, Reported};
    use hdr::Output::{Pq, ScRgb};
    use output::tests::{snapshot, window};

    /// Only direct scanout (a Wayland window) keeps more images, and only in the modes that
    /// show the newest frame: elsewhere 6 ahead piles submissions on the GPU and lost the
    /// device on a Windows Intel iGPU (#23086).
    #[test]
    fn newest_frame_modes_keep_more_images_only_for_direct_scanout() {
        use wgpu::PresentMode::{Fifo, Immediate, Mailbox};
        for mode in [Fifo, Mailbox, Immediate] {
            assert_eq!(frame_latency(mode, false), 2, "{mode:?} off scanout");
        }
        assert_eq!(
            frame_latency(Fifo, true),
            2,
            "Fifo shows every frame in order"
        );
        assert_eq!(frame_latency(Mailbox, true), 6);
        assert_eq!(frame_latency(Immediate, true), 6);
    }

    /// A swapchain that records what it was asked to present, and fails `fails`.
    #[derive(Default)]
    struct Swapchain {
        fails: Vec<Option<hdr::Output>>,
        /// Each encoding presented, with the luminance its metadata sends.
        asked: Vec<(Option<hdr::Output>, [f32; 3])>,
        sdr: usize,
    }
    impl Present for Swapchain {
        fn present(&mut self, output: &EffectiveOutput) -> std::result::Result<(), String> {
            self.asked.push((output.encoding, output.nits));
            if self.fails.contains(&output.encoding) {
                return Err("unsupported".into());
            }
            Ok(())
        }
        fn present_sdr(&mut self) {
            self.sdr += 1;
        }
    }

    const NO_PACK: FrameRequest = FrameRequest::new();
    fn on() -> Graphics {
        Graphics {
            hdr: HdrMode::On,
            ..Graphics::default()
        }
    }
    /// The candidate on a renderer whose frame is `applied`'s.
    fn candidate(
        settings: &Graphics,
        caps: OutputCapabilities,
        reading: DisplayReading,
        applied: &EffectiveOutput,
    ) -> EffectiveOutput {
        output::resolve_output(settings, caps, reading, applied.frame, true)
    }

    /// HDR stays on while the display offers scRGB instead of HDR10 and then HDR10 again:
    /// the swapchain, its metadata and the snapshot follow each, with no Off between.
    #[test]
    fn the_output_follows_pq_to_scrgb_and_back_while_hdr_stays_on() {
        let settings = on();
        let (mut caps, reading) = window(Some(Pq), Some(true));
        let mut applied = snapshot(&settings, NO_PACK, caps, reading);
        assert_eq!(applied.encoding, Some(Pq));
        let (mut swapchain, mut rejected) = (Swapchain::default(), None);
        for encoding in [ScRgb, Pq] {
            caps.hdr = Some(encoding);
            let next = candidate(&settings, caps, reading, &applied);
            applied = commit(&mut swapchain, &applied, next, caps, &mut rejected);
            assert_eq!(
                (applied.encoding, applied.offered),
                (Some(encoding), Some(encoding))
            );
            assert_eq!(
                applied.frame,
                snapshot(&settings, NO_PACK, caps, reading).frame
            );
        }
        let metadata = [400.0, 1000.0, 0.0];
        assert_eq!(
            swapchain.asked,
            [(Some(ScRgb), metadata), (Some(Pq), metadata)]
        );
        assert_eq!((rejected, swapchain.sdr), (None, 0));
    }

    /// The display reports the same luminance and HDR, but the surface now offers scRGB: the
    /// next due poll reads it, and the output follows with the same nits and report.
    #[test]
    fn a_change_of_offer_alone_is_seen_at_the_next_poll() {
        let settings = on();
        let (mut caps, mut reading) = window(Some(Pq), Some(true));
        let applied = snapshot(&settings, NO_PACK, caps, reading);
        let start = std::time::Instant::now();
        let mut watch = DisplayWatch {
            #[cfg(target_os = "linux")]
            wayland: None,
            polled: Some(start + super::super::DISPLAY_POLL),
            reader: None,
        };
        let same = reading;
        assert_eq!(watch.poll(reading, start, || unreachable!()), None);
        let due = start + super::super::DISPLAY_POLL;
        assert_eq!(watch.poll(reading, due, || same), Some(same));
        assert_eq!(watch.polled, Some(due + super::super::DISPLAY_POLL));
        assert!(observe(&mut reading, &mut caps, same, Some(Some(ScRgb))));
        // Nothing changed at the next poll, and offscreen nothing is offered to read.
        assert!(!observe(&mut reading, &mut caps, same, Some(Some(ScRgb))));
        assert!(!observe(&mut reading, &mut caps, same, None));
        let next = candidate(&settings, caps, reading, &applied);
        let published = commit(&mut Swapchain::default(), &applied, next, caps, &mut None);
        assert_eq!(published.encoding, Some(ScRgb));
        assert_eq!(
            (published.nits, published.reported, published.system_hdr),
            (applied.nits, applied.reported, applied.system_hdr)
        );
    }

    /// With a reader thread the render thread reads nothing at a due poll: it takes the newest
    /// reading handed over, the surface's offer with it, or nothing. Only the end of Auto's
    /// grace reads at once, and a reading handed over before it doesn't override that read.
    #[test]
    fn the_render_thread_only_takes_what_the_reader_hands_over() {
        /// A poll outside Auto's grace, which must not read.
        fn poll(
            watch: &mut DisplayWatch,
            reading: &mut DisplayReading,
            caps: &mut OutputCapabilities,
            now: Instant,
        ) -> bool {
            poll_display(
                Some(watch),
                reading,
                caps,
                None,
                now,
                || unreachable!(),
                || unreachable!(),
            )
        }
        let (mut caps, mut reading) = window(Some(Pq), Some(true));
        // Frames on a clock that ends before now: a fresh read finishes at the real time.
        let start = Instant::now() - Duration::from_secs(10);
        let at = |ms| start + Duration::from_millis(ms);
        let (hand, handed) = mpsc::channel();
        let mut watch = DisplayWatch {
            #[cfg(target_os = "linux")]
            wayland: None,
            polled: Some(start),
            reader: Some(DisplayReader {
                handed,
                stop: None,
                thread: None,
                fresh: None,
            }),
        };
        // Long past due, nothing handed over.
        assert!(!poll(&mut watch, &mut reading, &mut caps, at(5000)));
        // The thread's read: the offer alone changed.
        let same = reading;
        hand.send((same, Some(Some(ScRgb)), at(5005))).unwrap();
        assert!(poll(&mut watch, &mut reading, &mut caps, at(5010)));
        assert_eq!((reading, caps.hdr), (same, Some(ScRgb)));
        assert!(!poll(&mut watch, &mut reading, &mut caps, at(5020)));
        // Auto's grace from 5100 ends at 5600, the last read before it: read at once, and an
        // older reading the thread handed over meanwhile is dropped. So is one the thread
        // started while that read asked for the offer.
        let lost = DisplayReading {
            hdr: Some(false),
            ..same
        };
        hand.send((lost, Some(None), at(5590))).unwrap();
        let mut reads = 0;
        let read = || {
            reads += 1;
            same
        };
        let since = Some(at(5100));
        let (during, offered_after) = (hand.clone(), Some(Some(ScRgb)));
        let offered = move || {
            // Strictly before the cutoff taken after this returns: two `Instant::now()` can be equal.
            let started = Instant::now() - Duration::from_nanos(1);
            during.send((lost, Some(None), started)).unwrap();
            offered_after
        };
        let ended = poll_display(
            Some(&mut watch),
            &mut reading,
            &mut caps,
            since,
            at(5600),
            read,
            offered,
        );
        assert!(ended);
        assert_eq!((reads, reading, caps.hdr), (1, same, Some(ScRgb)));
        assert!(!poll(&mut watch, &mut reading, &mut caps, at(5610)));
        // A read the thread started before that read finished, handed over after it: dropped.
        hand.send((lost, Some(None), at(5599))).unwrap();
        assert!(!poll(&mut watch, &mut reading, &mut caps, at(5620)));
        assert_eq!((reading, caps.hdr), (same, Some(ScRgb)));
        // One it started after: taken.
        hand.send((lost, Some(None), Instant::now())).unwrap();
        assert!(poll(&mut watch, &mut reading, &mut caps, at(5640)));
        assert_eq!((reading, caps.hdr), (lost, None));
    }

    /// A configure refused after a display move reads the offer at once (`surface_refused`):
    /// a reading the thread started before that, handed over after it, would put the old
    /// offer back, so it is dropped.
    #[test]
    fn a_reading_from_before_a_refused_configure_is_dropped() {
        let (mut caps, mut reading) = window(Some(Pq), Some(true));
        let (hand, handed) = mpsc::channel();
        let mut watch = DisplayWatch {
            #[cfg(target_os = "linux")]
            wayland: None,
            polled: Some(Instant::now()),
            reader: Some(DisplayReader {
                handed,
                stop: None,
                thread: None,
                fresh: None,
            }),
        };
        // Strictly before the cutoff: two `Instant::now()` in a row can be equal.
        let before = Instant::now() - std::time::Duration::from_secs(1);
        let offered = offer_fresh(Some(&mut watch), || Some(None));
        caps.hdr = offered.flatten();
        hand.send((reading, Some(Some(Pq)), before)).unwrap();
        let now = Instant::now();
        let polled = poll_display(
            Some(&mut watch),
            &mut reading,
            &mut caps,
            None,
            now,
            || unreachable!(),
            || unreachable!(),
        );
        assert!(!polled);
        assert_eq!(caps.hdr, None);
    }

    /// The display's luminance, the UI brightness or Color Boost change on the same output: the values
    /// follow, and nothing is built or configured again.
    #[test]
    fn new_nits_on_the_same_output_build_nothing() {
        let mut settings = on();
        let (caps, mut reading) = window(Some(Pq), Some(true));
        let applied = snapshot(&settings, NO_PACK, caps, reading);
        reading.luminance = Some(Reported {
            paper_white: 250,
            peak: 600,
            peak_guessed: false,
        });
        // 150 nits under the reported paper white of 250: 0.6 of it.
        settings.hdr_ui_nits = 150;
        // Color Boost too: a new matrix on the same output.
        settings.hdr_color_boost = 50;
        let mut swapchain = Swapchain::default();
        let next = candidate(&settings, caps, reading, &applied);
        let published = commit(&mut swapchain, &applied, next, caps, &mut None);
        assert_eq!(published, next);
        assert_eq!(published.nits, [250.0, 600.0, 0.0]);
        assert_eq!(published.ui_brightness, 0.6);
        assert!(applied.gamut.is_none() && published.gamut.is_some());
        assert!(swapchain.asked.is_empty());
    }

    /// On Wayland, Color Boost follows the encoding presented: kept on PQ when the move to
    /// scRGB fails, left to the compositor once scRGB presents.
    #[test]
    fn color_boost_follows_the_encoding_presented_on_wayland() {
        let settings = Graphics {
            hdr_color_boost: 50,
            ..on()
        };
        let (mut caps, mut reading) = window(Some(Pq), Some(true));
        reading.compositor = true;
        let pq = snapshot(&settings, NO_PACK, caps, reading);
        assert!(pq.boost().is_some());
        caps.hdr = Some(ScRgb);
        let next = candidate(&settings, caps, reading, &pq);
        let mut failing = Swapchain {
            fails: vec![Some(ScRgb)],
            ..Default::default()
        };
        let kept = commit(&mut failing, &pq, next, caps, &mut None);
        assert_eq!(kept.encoding, Some(Pq));
        assert!(kept.boost().is_some() && !kept.compositor_stretches());
        let scrgb = commit(&mut Swapchain::default(), &pq, next, caps, &mut None);
        assert_eq!(scrgb.encoding, Some(ScRgb));
        assert!(scrgb.boost().is_none() && scrgb.compositor_stretches());
    }

    /// An encoding that fails is never the snapshot's: the output applied stays where it
    /// presents again, else SDR. It is not tried again each frame, nor for new nits, only
    /// once the request or the capabilities change.
    #[test]
    fn an_output_that_fails_is_never_active_nor_tried_every_frame() {
        let settings = on();
        let (mut caps, mut reading) = window(Some(Pq), Some(true));
        let pq = snapshot(&settings, NO_PACK, caps, reading);
        caps.hdr = Some(ScRgb);
        let mut swapchain = Swapchain {
            fails: vec![Some(ScRgb)],
            ..Default::default()
        };
        let mut rejected = None;
        let next = candidate(&settings, caps, reading, &pq);
        let published = commit(&mut swapchain, &pq, next, caps, &mut rejected);
        assert_eq!(published.encoding, Some(Pq));
        assert_eq!(swapchain.asked.len(), 2, "scRGB, then HDR10 again");
        // Frames after, and a new luminance: no new attempt.
        for paper_white in [400, 400, 300] {
            reading.luminance = Some(Reported {
                paper_white,
                peak: 1000,
                peak_guessed: false,
            });
            let next = candidate(&settings, caps, reading, &published);
            let again = commit(&mut swapchain, &published, next, caps, &mut rejected);
            assert_eq!(again.encoding, Some(Pq));
            assert_eq!(again.nits[0], paper_white as f32);
        }
        assert_eq!(swapchain.asked.len(), 2);
        // Another request (HDR Off, then On) tries it again.
        let off = Graphics::default();
        let sdr = commit(
            &mut swapchain,
            &published,
            candidate(&off, caps, reading, &published),
            caps,
            &mut rejected,
        );
        assert_eq!((sdr.encoding, rejected), (None, None));
        let next = candidate(&settings, caps, reading, &sdr);
        assert_eq!(
            commit(&mut swapchain, &sdr, next, caps, &mut rejected).encoding,
            None
        );
        assert_eq!(
            swapchain.asked.iter().map(|a| a.0).collect::<Vec<_>>(),
            [Some(ScRgb), Some(Pq), None, Some(ScRgb), None]
        );
        // So does another capability (the hold lifted here stands for any).
        caps.held = true;
        let held = candidate(&settings, caps, reading, &sdr);
        assert_eq!(held.encoding, None);
        commit(&mut swapchain, &sdr, held, caps, &mut rejected);
        caps.held = false;
        let asked = swapchain.asked.len();
        let next = candidate(&settings, caps, reading, &sdr);
        commit(&mut swapchain, &sdr, next, caps, &mut rejected);
        assert_eq!(swapchain.asked.len(), asked + 2);
        // The output applied failing too: SDR, never the failed one.
        let mut broken = Swapchain {
            fails: vec![Some(ScRgb), Some(Pq)],
            ..Default::default()
        };
        let next = candidate(&settings, caps, reading, &pq);
        let published = commit(&mut broken, &pq, next, caps, &mut None);
        assert_eq!((published.encoding, broken.sdr), (None, 1));
        assert_eq!(settings.hdr, HdrMode::On, "the mode stays");
        // A new surface forgets the failure (`surface_recreated`): the same request on the
        // same capabilities is tried again.
        let mut swapchain = Swapchain {
            fails: vec![Some(ScRgb)],
            ..Default::default()
        };
        let mut rejected = None;
        let next = candidate(&settings, caps, reading, &pq);
        for _ in 0..2 {
            commit(&mut swapchain, &pq, next, caps, &mut rejected);
        }
        assert_eq!(swapchain.asked.len(), 2);
        rejected = None;
        commit(&mut swapchain, &pq, next, caps, &mut rejected);
        assert_eq!(swapchain.asked.len(), 4);
    }

    /// The window on a display without HDR: HDR10 no longer configures and the surface, read
    /// again, offers no HDR, so SDR is configured in the same frame. Offered scRGB instead, the
    /// next frame moves to it; an SDR swapchain that fails, an encoding still offered or no
    /// surface change nothing.
    #[test]
    fn hdr_that_no_longer_configures_goes_sdr_in_the_same_frame() {
        assert!(sdr_at_once(Some(Pq), Some(None)));
        for (presented, offered) in [
            (Some(Pq), Some(Some(ScRgb))),
            (Some(ScRgb), Some(Some(ScRgb))),
            (None, Some(None)),
            (Some(Pq), None),
        ] {
            assert!(
                !sdr_at_once(presented, offered),
                "{presented:?} {offered:?}"
            );
        }
        // SDR is presented and published on the same frame, and the next frame, resolving on
        // the offer read, configures nothing more.
        let settings = on();
        let (mut caps, reading) = window(Some(Pq), Some(true));
        let pq = snapshot(&settings, NO_PACK, caps, reading);
        let mut swapchain = Swapchain::default();
        let sdr = refused(pq, Some(None), || swapchain.present_sdr());
        assert_eq!(
            (sdr.encoding, sdr.frame, swapchain.sdr),
            (None, pq.frame, 1)
        );
        caps.hdr = None;
        let next = candidate(&settings, caps, reading, &sdr);
        let published = commit(&mut swapchain, &sdr, next, caps, &mut None);
        assert_eq!((published.encoding, swapchain.sdr), (None, 1));
        assert!(swapchain.asked.is_empty());
        // Offered scRGB, nothing changes at once.
        assert_eq!(refused(pq, Some(Some(ScRgb)), || unreachable!()), pq);
    }

    /// A window in Auto presenting HDR10 at 400/1000 nits on the layered frame, followed on
    /// fake time as the game follows a renderer each frame: `display_changed`, then
    /// `update_output` where it says so.
    struct Auto {
        settings: Graphics,
        start: Instant,
        watch: DisplayWatch,
        reading: DisplayReading,
        caps: OutputCapabilities,
        applied: EffectiveOutput,
        since: Option<Instant>,
        swapchain: Swapchain,
        /// What the system reports when it is read, and when (ms) it was.
        report: DisplayReading,
        reads: Vec<u64>,
        /// The game follows the frame: the frames it made the
        /// renderer again for. `None`: the renderer keeps the frame it was made with.
        made: Option<Vec<output::FrameConfiguration>>,
    }
    impl Auto {
        /// `polled`: the system is read every `DISPLAY_POLL` from 0, else it sends events
        /// (`event`), as on Wayland.
        fn new(polled: bool) -> Self {
            let settings = Graphics {
                hdr: HdrMode::Auto,
                ..Graphics::default()
            };
            let (caps, reading) = window(Some(Pq), Some(true));
            let applied = snapshot(&settings, NO_PACK, caps, reading);
            assert!(applied.encoding == Some(Pq) && applied.frame.hud_layer);
            let start = Instant::now();
            Self {
                settings,
                start,
                watch: DisplayWatch {
                    #[cfg(target_os = "linux")]
                    wayland: None,
                    polled: polled.then_some(start),
                    reader: None,
                },
                reading,
                caps,
                applied,
                since: None,
                swapchain: Swapchain::default(),
                report: reading,
                reads: Vec::new(),
                made: None,
            }
        }
        /// A frame at `ms`.
        fn frame(&mut self, ms: u64) {
            if self.read_display(ms) {
                self.update(ms);
            }
        }
        /// `Renderer::read_display` at `ms`.
        fn read_display(&mut self, ms: u64) -> bool {
            let now = self.start + Duration::from_millis(ms);
            let (report, offer, reads) = (self.report, Some(self.caps.hdr), &mut self.reads);
            let read = || {
                reads.push(ms);
                report
            };
            let (reading, caps) = (&mut self.reading, &mut self.caps);
            poll_display(
                Some(&mut self.watch),
                reading,
                caps,
                self.since,
                now,
                read,
                || offer,
            )
        }
        /// Frames from `from` to `to` ms, every 10 ms.
        fn frames(&mut self, from: u64, to: u64) {
            for ms in (from..=to).step_by(10) {
                self.frame(ms);
            }
        }
        /// What the system reports from `ms` on: HDR `hdr`, with no luminance unless it is
        /// HDR, at 300/800 nits then.
        fn reports(&mut self, hdr: Option<bool>, offer: Option<hdr::Output>) {
            self.report = DisplayReading {
                luminance: (hdr == Some(true)).then_some(Reported {
                    paper_white: 300,
                    peak: 800,
                    peak_guessed: false,
                }),
                primaries: None,
                hdr,
                compositor: false,
            };
            self.caps.hdr = offer;
        }
        /// The system's event at `ms`, with what it now `reports`.
        fn event(&mut self, ms: u64, hdr: Option<bool>, offer: Option<hdr::Output>) {
            self.reports(hdr, offer);
            self.reading = self.report;
            self.update(ms);
        }
        /// `update_output` at `ms`, in its order.
        fn update(&mut self, ms: u64) {
            let now = self.start + Duration::from_millis(ms);
            if grace_over(self.since, now) {
                self.read_display(ms);
            }
            let applied = &self.applied;
            let reading = auto_grace(
                now,
                self.settings.hdr,
                self.caps.hdr,
                self.reading,
                applied,
                &mut self.since,
            );
            let next = candidate(&self.settings, self.caps, reading, applied);
            self.applied = commit(&mut self.swapchain, applied, next, self.caps, &mut None);
            // While HDR stays on, the frame the game asks for (`Renderer::requested_frame`) is
            // this one: no new renderer.
            let reading = graced(self.since, self.reading, &self.applied);
            let frame = output::resolve_frame(
                &self.settings,
                NO_PACK,
                self.caps,
                reading,
                wgpu::TextureFormat::Bgra8UnormSrgb,
            );
            let Some(made) = &mut self.made else {
                assert_eq!(
                    frame == self.applied.frame,
                    self.applied.hdr_on(),
                    "{ms} ms"
                );
                return;
            };
            if frame != self.applied.frame {
                // The game's `follow_frame`: a renderer for that frame, which presents SDR
                // until the settings are applied to it, with a watch and a timer of its own.
                made.push(frame);
                let new = output::resolve_output(&self.settings, self.caps, reading, frame, false);
                let next = candidate(&self.settings, self.caps, self.reading, &new);
                self.since = None;
                self.applied = commit(&mut self.swapchain, &new, next, self.caps, &mut None);
            }
        }
        fn presented(&self) -> Vec<Option<hdr::Output>> {
            self.swapchain.asked.iter().map(|a| a.0).collect()
        }
    }

    /// The display's report flickers off and back, false or unknown: HDR stays on, nothing
    /// is presented again, and the shader `Frame`, what the settings show as active and the
    /// nits stay as they were applied, even while the report says nothing of them.
    #[test]
    fn a_report_that_flickers_off_and_back_swaps_nothing() {
        for lost in [Some(false), None] {
            let mut auto = Auto::new(false);
            let before = auto.applied;
            auto.event(0, Some(true), Some(Pq));
            auto.frames(0, 90);
            let fresh = auto.applied;
            assert_eq!(fresh.nits, [300.0, 800.0, 0.0], "a positive report applies");
            auto.event(100, lost, Some(Pq));
            auto.frames(100, 390);
            assert_eq!(auto.applied, fresh, "{lost:?}");
            assert!(auto.applied.requests_hdr(HdrMode::Auto) && auto.applied.display().hdr);
            auto.event(400, Some(true), Some(Pq));
            auto.frames(400, 1500);
            assert_eq!((auto.applied, auto.since), (fresh, None), "{lost:?}");
            assert!(auto.presented().is_empty(), "{lost:?}");
            assert_eq!(auto.applied.frame, before.frame);
        }
    }

    /// Auto on, off and on again where the frame follows HDR: the system's HDR turns off
    /// (Win+Alt+B, the window on another display) and comes back. HDR turns off once the loss
    /// has held, and the renderer is made for the 8-bit frame; back, it is made for the
    /// layered one, and the output is the one it started with: encoding, frame, nits and UI
    /// brightness.
    #[test]
    fn auto_on_off_on_ends_on_the_output_it_started_with() {
        let mut auto = Auto::new(true);
        auto.made = Some(Vec::new());
        let (before, reported) = (auto.applied, auto.report);
        auto.frames(0, 1990);
        assert_eq!(auto.applied, before);
        auto.reports(Some(false), Some(Pq));
        auto.frames(2000, 2490);
        assert_eq!(auto.applied, before, "the loss has not held yet");
        auto.frames(2500, 3990);
        let off = auto.applied;
        assert_eq!((off.encoding, off.system_hdr), (None, Some(false)));
        assert_eq!(
            (off.frame.format, off.frame.hud_layer),
            (wgpu::TextureFormat::Bgra8Unorm, false)
        );
        assert_eq!(auto.made.as_deref(), Some(&[off.frame][..]));
        auto.report = reported;
        auto.frames(4000, 5990);
        assert_eq!(auto.applied, before);
        assert_eq!(auto.made.as_deref(), Some(&[off.frame, before.frame][..]));
        // Off once; on again on the 8-bit frame as the display says so, then on the frame
        // made for it.
        assert_eq!(auto.presented(), [None, Some(Pq), Some(Pq)]);
    }

    /// A loss held through 600 ms turns HDR off once, at 500 ms, and on an event-driven
    /// display with no event then. The same loss reported again doesn't restart the timer.
    #[test]
    fn a_loss_held_turns_hdr_off_once_at_the_deadline() {
        for lost in [Some(false), None] {
            let mut auto = Auto::new(false);
            auto.event(0, lost, Some(Pq));
            auto.frames(0, 190);
            auto.event(200, lost, Some(Pq));
            auto.frames(200, 490);
            assert_eq!(auto.applied.encoding, Some(Pq), "{lost:?}");
            auto.frame(500);
            assert_eq!(auto.applied.encoding, None, "{lost:?}");
            auto.frames(500, 3000);
            assert_eq!(auto.presented(), [None], "{lost:?}");
            assert_eq!(auto.since, None);
        }
    }

    /// Where the system is polled, a false read by the poll that starts the timer is read
    /// again at the deadline, not two seconds after, before it counts: the display came back
    /// meanwhile, so HDR stays; where it didn't, HDR turns off then. The two-second cadence
    /// stays otherwise.
    #[test]
    fn a_polled_false_is_read_again_at_the_deadline() {
        for back in [true, false] {
            let mut auto = Auto::new(true);
            auto.frames(0, 1990);
            auto.reports(Some(false), Some(Pq));
            auto.frame(2000);
            assert_eq!(
                (auto.applied.encoding, auto.since.is_some()),
                (Some(Pq), true)
            );
            if back {
                auto.reports(Some(true), Some(Pq));
            }
            auto.frames(2010, 2490);
            assert_eq!(auto.applied.encoding, Some(Pq), "never before the deadline");
            auto.frames(2500, 4990);
            assert_eq!(auto.reads, [0, 2000, 2500, 4500], "back {back}");
            let after = if back { vec![] } else { vec![None] };
            assert_eq!(auto.presented(), after, "back {back}");
        }
    }

    /// A settings change at the deadline, before the frame's poll (a slider, F11), reads the
    /// display before the grace ends, and the frame after reads it no more: the display came
    /// back meanwhile, so HDR stays; where it didn't, HDR turns off then, once.
    #[test]
    fn a_settings_change_at_the_deadline_reads_the_display_first() {
        for back in [true, false] {
            let mut auto = Auto::new(true);
            auto.frames(0, 1990);
            auto.reports(Some(false), Some(Pq));
            auto.frame(2000);
            if back {
                auto.reports(Some(true), Some(Pq));
            }
            auto.frames(2010, 2490);
            auto.update(2500);
            assert_eq!(auto.applied.hdr_on(), back, "back {back}");
            auto.frames(2500, 4990);
            assert_eq!(auto.reads, [0, 2000, 2500, 4500], "back {back}");
            let after = if back { vec![] } else { vec![None] };
            assert_eq!(auto.presented(), after, "back {back}");
        }
    }

    /// A positive report clears the timer: a later loss has its own 500 ms.
    #[test]
    fn a_positive_report_clears_the_timer() {
        let mut auto = Auto::new(false);
        auto.event(100, Some(false), Some(Pq));
        auto.event(300, Some(true), Some(Pq));
        auto.event(700, Some(false), Some(Pq));
        auto.frames(700, 1190);
        assert_eq!(auto.applied.encoding, Some(Pq));
        auto.frame(1200);
        assert_eq!(auto.presented(), [None]);
    }

    /// Off acts at once, and On or Off clear the timer: Auto again starts it anew.
    #[test]
    fn off_and_on_take_no_grace() {
        let mut auto = Auto::new(false);
        auto.event(100, Some(false), Some(Pq));
        auto.settings.hdr = HdrMode::Off;
        auto.update(200);
        assert_eq!((auto.presented(), auto.since), (vec![None], None));
        let mut auto = Auto::new(false);
        auto.event(100, Some(false), Some(Pq));
        auto.settings.hdr = HdrMode::On;
        auto.update(200);
        assert_eq!((auto.applied.encoding, auto.since), (Some(Pq), None));
        auto.settings.hdr = HdrMode::Auto;
        auto.update(300);
        auto.frames(300, 790);
        assert_eq!(auto.applied.encoding, Some(Pq));
        auto.frame(800);
        assert_eq!(auto.presented(), [None]);
    }

    /// The surface no longer offering the encoding presented ends the grace at once: SDR
    /// without a report, the other encoding with one.
    #[test]
    fn an_encoding_no_longer_offered_is_not_kept() {
        for offer in [None, Some(ScRgb)] {
            let mut auto = Auto::new(false);
            auto.event(100, Some(false), Some(Pq));
            auto.event(200, Some(false), offer);
            assert_eq!((auto.presented(), auto.since), (vec![None], None));
            let mut auto = Auto::new(false);
            auto.event(100, None, offer);
            assert_eq!(auto.presented(), [None], "{offer:?}");
        }
        let mut auto = Auto::new(false);
        auto.event(100, Some(false), Some(Pq));
        auto.event(200, Some(true), Some(ScRgb));
        assert_eq!(auto.presented(), [Some(ScRgb)]);
    }

    /// Two windows' timers run apart.
    #[test]
    fn two_renderers_keep_their_own_timer() {
        let (mut a, mut b) = (Auto::new(false), Auto::new(false));
        b.start = a.start;
        a.event(100, Some(false), Some(Pq));
        b.event(300, Some(false), Some(Pq));
        a.event(400, Some(true), Some(Pq));
        for ms in (300..=900).step_by(10) {
            a.frame(ms);
            b.frame(ms);
            assert_eq!(b.applied.hdr_on(), ms < 800, "{ms} ms");
        }
        assert_eq!((a.presented(), b.presented()), (vec![], vec![None]));
    }
}
