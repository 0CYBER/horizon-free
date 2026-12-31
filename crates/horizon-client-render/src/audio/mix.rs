// OpenAL Soft-matched stereo panning, distance attenuation, and block mixing.

/// OpenAL Soft's stereo gains `[left, right]` for a mono source in a
/// direction given in listener space (right, up, forward; any length).
/// Vanilla's context (`Library.createAttributes`: HRTF off) on a stereo
/// output renders pairwise: front azimuths are stretched by 1.5
/// (`ScaleAzimuthFront`, so 60 degrees off-centre pans fully) and the
/// direction is decoded by the first-order stereo decoder, 0.5 W, 0.5 Y and
/// 0.0957 X in this scaling. A centred source gets 0.596 on each side, one
/// behind 0.404, one above or below 0.5, one at the source's own position
/// is panned to the front. Matches OpenAL Soft 1.25.2 (LWJGL 3.4.3, the
/// pinned client's) rendered through `ALC_SOFT_loopback` within 1e-5.
fn stereo_gains(right: f32, up: f32, forward: f32) -> [f32; 2] {
    let length = (right * right + up * up + forward * forward).sqrt();
    stereo_gains_with_length(right, up, forward, length)
}
#[inline]
fn stereo_gains_with_length(right: f32, _up: f32, forward: f32, length: f32) -> [f32; 2] {
    if length <= f32::EPSILON {
        return stereo_gains_with_length(0.0, 0.0, 1.0, 1.0);
    }
    // Original formula:
    //   let u = (up / length).clamp(-1.0, 1.0);
    //   let cos_elev = (1.0 - u * u).max(0.0).sqrt();
    //   let mut azimuth = right.atan2(forward);
    //   if azimuth.abs() < FRAC_PI_2 {
    //       azimuth = (azimuth.abs() * 1.5).min(FRAC_PI_2).copysign(azimuth);
    //   }
    //   let (sin_az, cos_az) = azimuth.sin_cos();
    //   let side = sin_az * cos_elev;
    //   let front = cos_az * cos_elev * 0.095_660_8;
    //
    // Using cos_elev = hypot(right, forward) / length and exact half-/triple-angle
    // identities for 1.5 * theta = 3 * (theta / 2) eliminates both `atan2f` and `sincosf`:
    //   cos(3*phi) = cos(phi) * (2 * cos(theta) - 1)
    //   sin(3*phi) = sin(phi) * (2 * cos(theta) + 1)
    // where phi = theta / 2 and cos(theta) = forward / hypot(right, forward).
    let inv_len = 1.0 / length;
    let (side, front) = if forward <= 0.0 {
        // Back hemisphere (|azimuth| >= pi/2): no 1.5x azimuth scaling, so
        // sin(az) * cos_elev = right / length and cos(az) * cos_elev = forward / length.
        (right * inv_len, forward * inv_len * 0.095_660_8)
    } else {
        let horiz = (right * right + forward * forward).sqrt();
        let cos_elev = horiz * inv_len;
        // Front flanks (|azimuth| >= pi/3 <=> |right| >= sqrt(3) * forward):
        // 1.5 * |azimuth| clamps to pi/2, so sin(az) = sign(right) and cos(az) = 0.
        if right * right >= 3.0 * forward * forward {
            (cos_elev.copysign(right), 0.0)
        } else {
            // Front cone (|azimuth| < pi/3, horiz >= forward > 0).
            let c = forward / horiz;
            let cos_half = (0.5 * (1.0 + c)).sqrt();
            let sin_half = (right.abs() / horiz) / (2.0 * cos_half);
            let sin_az = (sin_half * (2.0 * c + 1.0)).copysign(right);
            let cos_az = cos_half * (2.0 * c - 1.0);
            (sin_az * cos_elev, cos_az * cos_elev * 0.095_660_8)
        }
    };
    [0.5 - 0.5 * side + front, 0.5 + 0.5 * side + front]
}
/// The gain OpenAL applies for distance (`AL_LINEAR_DISTANCE` with reference
/// distance 0 and rolloff 1: the distance clamps to the max distance).
fn distance_gain(linear: Option<f32>, distance: f32) -> f32 {
    match linear {
        None => 1.0,
        Some(max) if max > 0.0 => (1.0 - distance.min(max) / max).clamp(0.0, 1.0),
        Some(_) => 0.0,
    }
}
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
fn mix_channel(
    position: &mut f64,
    state: &mut State,
    looping: bool,
    samples: &[f32],
    source_channels: usize,
    frames: usize,
    out: &mut [f32],
    channels: usize,
    left: f32,
    right: f32,
    gain: f32,
    step: f64,
) {
    let buffer_frames = out.len() / channels;
    // Fast path: 1:1 unpitched sample-aligned stereo playback staying within the clip.
    if channels == 2 && step == 1.0 && *position >= 0.0 && position.fract() == 0.0 {
        let start_i = *position as usize;
        if start_i
            .checked_add(buffer_frames)
            .is_some_and(|end| end < frames)
        {
            if source_channels > 1 {
                for (frame, src) in out.as_chunks_mut::<2>().0.iter_mut().zip(
                    samples[start_i * 2..(start_i + buffer_frames) * 2]
                        .as_chunks::<2>()
                        .0,
                ) {
                    frame[0] += src[0] * left;
                    frame[1] += src[1] * right;
                }
            } else {
                for (frame, &s) in out
                    .as_chunks_mut::<2>()
                    .0
                    .iter_mut()
                    .zip(&samples[start_i..start_i + buffer_frames])
                {
                    frame[0] += s * left;
                    frame[1] += s * right;
                }
            }
            *position = (start_i + buffer_frames) as f64;
            return;
        }
    }
    match (source_channels > 1, channels >= 2) {
        (false, true) => {
            // Stereo out: fixed-size frames and a source slice bounded by `frames`, with the
            // position kept in a local across the buffer. Same interpolation arithmetic and
            // the same sequence of `position += step` updates as the general loop below.
            if channels == 2
                && out.len() == buffer_frames * 2
                && let Some(src) = samples.get(..frames)
            {
                let mut pos = *position;
                for frame in out.as_chunks_mut::<2>().0 {
                    let mut i = pos as usize;
                    if i + 1 >= frames {
                        if looping && frames > 1 {
                            pos = 0.0;
                            i = 0;
                        } else {
                            *state = State::Stopped;
                            *position = pos;
                            return;
                        }
                    }
                    let t = (pos - i as f64) as f32;
                    let s = src[i] + (src[i + 1] - src[i]) * t;
                    frame[0] += s * left;
                    frame[1] += s * right;
                    pos += step;
                }
                *position = pos;
                return;
            }
            for frame in out.chunks_mut(channels) {
                let mut i = *position as usize;
                if i + 1 >= frames {
                    if looping && frames > 1 {
                        *position = 0.0;
                        i = 0;
                    } else {
                        *state = State::Stopped;
                        break;
                    }
                }
                let t = (*position - i as f64) as f32;
                let s = samples[i] + (samples[i + 1] - samples[i]) * t;
                frame[0] += s * left;
                frame[1] += s * right;
                *position += step;
            }
        }
        (true, true) => {
            if channels == 2
                && out.len() == buffer_frames * 2
                && let Some(src) = frames.checked_mul(2).and_then(|n| samples.get(..n))
            {
                let mut pos = *position;
                for frame in out.as_chunks_mut::<2>().0 {
                    let mut i = pos as usize;
                    if i + 1 >= frames {
                        if looping && frames > 1 {
                            pos = 0.0;
                            i = 0;
                        } else {
                            *state = State::Stopped;
                            *position = pos;
                            return;
                        }
                    }
                    let t = (pos - i as f64) as f32;
                    let l = src[i * 2] + (src[(i + 1) * 2] - src[i * 2]) * t;
                    let r = src[i * 2 + 1] + (src[(i + 1) * 2 + 1] - src[i * 2 + 1]) * t;
                    frame[0] += l * left;
                    frame[1] += r * right;
                    pos += step;
                }
                *position = pos;
                return;
            }
            for frame in out.chunks_mut(channels) {
                let mut i = *position as usize;
                if i + 1 >= frames {
                    if looping && frames > 1 {
                        *position = 0.0;
                        i = 0;
                    } else {
                        *state = State::Stopped;
                        break;
                    }
                }
                let t = (*position - i as f64) as f32;
                let l = samples[i * 2] + (samples[(i + 1) * 2] - samples[i * 2]) * t;
                let r = samples[i * 2 + 1] + (samples[(i + 1) * 2 + 1] - samples[i * 2 + 1]) * t;
                frame[0] += l * left;
                frame[1] += r * right;
                *position += step;
            }
        }
        (false, false) => {
            if channels == 1
                && let Some(src) = samples.get(..frames)
            {
                let mut pos = *position;
                for frame in out.iter_mut() {
                    let mut i = pos as usize;
                    if i + 1 >= frames {
                        if looping && frames > 1 {
                            pos = 0.0;
                            i = 0;
                        } else {
                            *state = State::Stopped;
                            *position = pos;
                            return;
                        }
                    }
                    let t = (pos - i as f64) as f32;
                    let s = src[i] + (src[i + 1] - src[i]) * t;
                    // A mono output has no panning: the source's own gain.
                    *frame += s * gain;
                    pos += step;
                }
                *position = pos;
                return;
            }
            for frame in out.chunks_mut(channels) {
                let mut i = *position as usize;
                if i + 1 >= frames {
                    if looping && frames > 1 {
                        *position = 0.0;
                        i = 0;
                    } else {
                        *state = State::Stopped;
                        break;
                    }
                }
                let t = (*position - i as f64) as f32;
                let s = samples[i] + (samples[i + 1] - samples[i]) * t;
                // A mono output has no panning: the source's own gain.
                frame[0] += s * gain;
                *position += step;
            }
        }
        (true, false) => {
            if channels == 1
                && let Some(src) = frames.checked_mul(2).and_then(|n| samples.get(..n))
            {
                let mut pos = *position;
                for frame in out.iter_mut() {
                    let mut i = pos as usize;
                    if i + 1 >= frames {
                        if looping && frames > 1 {
                            pos = 0.0;
                            i = 0;
                        } else {
                            *state = State::Stopped;
                            *position = pos;
                            return;
                        }
                    }
                    let t = (pos - i as f64) as f32;
                    let l = src[i * 2] + (src[(i + 1) * 2] - src[i * 2]) * t;
                    let r = src[i * 2 + 1] + (src[(i + 1) * 2 + 1] - src[i * 2 + 1]) * t;
                    *frame += (l + r) * 0.5 * gain;
                    pos += step;
                }
                *position = pos;
                return;
            }
            for frame in out.chunks_mut(channels) {
                let mut i = *position as usize;
                if i + 1 >= frames {
                    if looping && frames > 1 {
                        *position = 0.0;
                        i = 0;
                    } else {
                        *state = State::Stopped;
                        break;
                    }
                }
                let t = (*position - i as f64) as f32;
                let l = samples[i * 2] + (samples[(i + 1) * 2] - samples[i * 2]) * t;
                let r = samples[i * 2 + 1] + (samples[(i + 1) * 2 + 1] - samples[i * 2 + 1]) * t;
                frame[0] += (l + r) * 0.5 * gain;
                *position += step;
            }
        }
    }
}
// Only the output stream mixes; a build without one (no `audio` feature) never does.
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
fn mix(mixer: &mut Mixer, data: &mut [f32], channels: usize, rate: u32) {
    if channels == 0 {
        return;
    }
    data.fill(0.0);
    let muffling = mixer.muffle.active();
    // Idle fast path: no active sources, reverbs, or muffle -> skip trig, scanning, and per-frame limiter.
    if mixer.channels.is_empty()
        && mixer.mod_streams.is_empty()
        && mixer.released.is_empty()
        && !muffling
        && !mixer.reverbs.any_active()
    {
        mixer.muffle.current = [0.0; 2];
        mixer.muffle.stages = [[0.0; 2]; 2];
        if mixer.limiter_peak > 1.0 {
            let frames = data.len() / channels;
            let decay = (-(frames as f32) / (0.2 * rate as f32)).exp();
            mixer.limiter_peak = (mixer.limiter_peak * decay).max(1.0);
        } else {
            mixer.limiter_peak = 1.0;
        }
        return;
    }
    let frames = data.len() / channels;
    let max_samples = reverb::SEND_BLOCK_FRAMES * channels;
    let mut remaining = data.len();
    for chunk in data.chunks_mut(max_samples) {
        remaining -= chunk.len();
        mix_block(mixer, chunk, channels, rate, frames, remaining == 0);
    }
    // Limit the whole buffer together, preserving waveform and stereo balance
    // instead of flattening each overloaded sample; release over 200 ms
    // (OpenAL Soft's output limiter, `ALC_OUTPUT_LIMITER_SOFT`, releases
    // over 0.2 s). Skip the scaling pass when no sample exceeds 1.0 and the
    // limiter is already idle.
    let peak = data.iter().fold(1.0f32, |peak, s| peak.max(s.abs()));
    mixer.limiter_peak = mixer.limiter_peak.max(peak);
    if mixer.limiter_peak > 1.0 {
        let release = (-1.0 / (0.2 * rate as f32)).exp();
        for frame in data.chunks_mut(channels) {
            let gain = mixer.limiter_peak.recip();
            for s in frame {
                *s *= gain;
            }
            mixer.limiter_peak = (mixer.limiter_peak * release).max(peak);
        }
    }
}
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
fn mix_block(
    mixer: &mut Mixer,
    data: &mut [f32],
    channels: usize,
    rate: u32,
    callback_frames: usize,
    last: bool,
) {
    let muffling = mixer.muffle.active();
    // The camera's forward and up vectors (`Camera.forwardVector`/`upVector`)
    // and OpenAL's right = forward x up.
    let basis = |yaw: f32, pitch: f32| {
        let (yaw, pitch) = (f64::from(yaw.to_radians()), f64::from(pitch.to_radians()));
        let (yaw_sin, yaw_cos) = yaw.sin_cos();
        let (pitch_sin, pitch_cos) = pitch.sin_cos();
        let forward = [-yaw_sin * pitch_cos, -pitch_sin, yaw_cos * pitch_cos];
        let up = [-yaw_sin * pitch_sin, pitch_cos, yaw_cos * pitch_sin];
        let right = [
            forward[1] * up[2] - forward[2] * up[1],
            forward[2] * up[0] - forward[0] * up[2],
            forward[0] * up[1] - forward[1] * up[0],
        ];
        (forward, up, right)
    };
    let shared = !mixer.listeners.is_empty();
    let primary_world = mixer.worlds.get(&0).copied().unwrap_or_default();
    let mut primary_basis: Option<Basis> = None;
    if shared {
        // Every camera hearing (splitscreen: the other players' too), in the mixer's own buffer.
        mixer.cameras.clear();
        mixer.cameras.extend(
            std::iter::once((
                0,
                (mixer.listener, mixer.listener_yaw, mixer.listener_pitch),
            ))
            .chain(
                mixer
                    .listeners
                    .iter()
                    .map(|(&owner, &camera)| (owner, camera)),
            )
            .map(|(owner, (at, yaw, pitch))| {
                (
                    at,
                    basis(yaw, pitch),
                    mixer.worlds.get(&owner).copied().unwrap_or_default(),
                )
            }),
        );
    }
    let dot = |a: [f64; 3], b: [f64; 3]| (a[0] * b[0] + a[1] * b[1] + a[2] * b[2]) as f32;
    let buffer_frames = data.len() / channels;
    // A mod's muffle: the sounds it doesn't exempt mix into a bus of their own first.
    let mut bus = std::mem::take(&mut mixer.muffle.bus);
    if muffling {
        bus.clear();
        bus.resize(data.len(), 0.0);
    }
    let listener_pos = mixer.listener;
    let listener_yaw = mixer.listener_yaw;
    let listener_pitch = mixer.listener_pitch;
    let cameras = &mixer.cameras;
    let bank = mixer.hrtf.current();
    for c in mixer.channels.values_mut() {
        let Channel {
            samples,
            position,
            state,
            gain: ch_gain,
            pitch,
            linear,
            looping,
            at: ch_at,
            relative,
            world,
            unmuffled,
            played,
            rising,
            owner,
            effects,
            fx,
            binaural,
            stream,
            ..
        } = c;
        if *state != State::Playing {
            continue;
        }
        let Some((samples, source_rate, source_channels)) = samples.as_ref() else {
            continue;
        };
        let source_channels = *source_channels as usize;
        // A stream's decoder loops it: its window only plays out, and only once complete.
        let looping = *looping && stream.is_none();
        if stream.as_ref().is_some_and(|s| !s.ended) {
            let step = f64::from(*source_rate) / f64::from(rate) * f64::from(pitch.max(0.0));
            let fastest = played.map_or(step, |p| p.step.max(step));
            let frames = samples.len() / source_channels;
            if *position + fastest * buffer_frames as f64 >= frames as f64 - 1.0 {
                mixer.underruns += 1;
                continue;
            }
        }
        // OpenAL plays a multi-channel buffer direct: no panning and no distance attenuation
        // (`CalcVoiceParams`' non-spatialized path, vanilla's HRTF-off stereo context). Vanilla's
        // music and records are stereo. A mono buffer is the positional one.
        let direct = source_channels > 1;
        let plain_fx = fx.is_plain(effects);
        if !plain_fx && let Some(voice) = binaural.as_deref_mut() {
            voice.clear();
        }
        let mut headphone = plain_fx
            .then(|| bank.zip(binaural.as_deref_mut()))
            .flatten();
        let mut pan = |right: f32, up: f32, forward: f32, distance: f32| {
            if let Some((bank, voice)) = &mut headphone {
                let direction = if distance <= f32::EPSILON {
                    [0.0, 0.0, 1.0]
                } else {
                    [right, up, forward]
                };
                voice.aim(bank, direction, buffer_frames);
                [1.0; 2]
            } else {
                stereo_gains_with_length(right, up, forward, distance)
            }
        };
        let at = [
            f64::from(ch_at[0]),
            f64::from(ch_at[1]),
            f64::from(ch_at[2]),
        ];
        let away = |listener: [f64; 3]| {
            [
                at[0] - listener[0],
                at[1] - listener[1],
                at[2] - listener[2],
            ]
        };
        let length_sq = |d: [f64; 3]| d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
        let (gain, [left, right]) = if !shared {
            if !*relative && primary_world != *world {
                (0.0, [0.0, 0.0])
            } else if direct {
                let gain = ch_gain.clamp(0.0, 1.0);
                (gain, [gain, gain])
            } else {
                let d = if *relative { at } else { away(listener_pos) };
                let d_sqr = length_sq(d);
                let zero = linear.is_some_and(|max| {
                    let max_d = f64::from(max);
                    max <= 0.0 || (!*relative && d_sqr >= max_d * max_d)
                });
                if zero {
                    (0.0, [0.0, 0.0])
                } else {
                    let distance = d_sqr.sqrt() as f32;
                    let gain = ch_gain.clamp(0.0, 1.0) * distance_gain(*linear, distance);
                    let [left, right] = if *relative {
                        pan(d[0] as f32, d[1] as f32, -d[2] as f32, distance)
                    } else {
                        let (forward, up, right_v) = *primary_basis
                            .get_or_insert_with(|| basis(listener_yaw, listener_pitch));
                        pan(dot(d, right_v), dot(d, up), dot(d, forward), distance)
                    };
                    (gain, [left * gain, right * gain])
                }
            }
        } else {
            let camera = cameras
                .iter()
                .filter(|camera| *relative || camera.2 == *world)
                .min_by(|a, b| length_sq(away(a.0)).total_cmp(&length_sq(away(b.0))))
                .map(|camera| (camera.0, camera.1));
            let Some((listener, (forward, up, right_v))) = camera else {
                // Camera in another world: inaudible, still advances position below.
                if let Some((_, voice)) = headphone {
                    voice.clear();
                }
                let step = f64::from(*source_rate) / f64::from(rate) * f64::from(pitch.max(0.0));
                let frames = samples.len() / source_channels;
                advance_inaudible(position, state, looping, frames, buffer_frames, step);
                *played = Some(Played {
                    gains: [0.0; 3],
                    step,
                });
                continue;
            };
            if direct {
                let gain = ch_gain.clamp(0.0, 1.0);
                (gain, [gain, gain])
            } else {
                let d = if *relative { at } else { away(listener) };
                let d_sqr = length_sq(d);
                let zero = linear.is_some_and(|max| {
                    let max_d = f64::from(max);
                    max <= 0.0 || (!*relative && d_sqr >= max_d * max_d)
                });
                if zero {
                    (0.0, [0.0, 0.0])
                } else {
                    let distance = d_sqr.sqrt() as f32;
                    let gain = ch_gain.clamp(0.0, 1.0) * distance_gain(*linear, distance);
                    let [mut left, mut right] = if *relative {
                        pan(d[0] as f32, d[1] as f32, -d[2] as f32, distance)
                    } else {
                        pan(dot(d, right_v), dot(d, up), dot(d, forward), distance)
                    };
                    let middle = (left + right) * 0.5;
                    left = middle + (left - middle) * 0.5;
                    right = middle + (right - middle) * 0.5;
                    (gain, [left * gain, right * gain])
                }
            }
        };
        let step = f64::from(*source_rate) / f64::from(rate) * f64::from(pitch.max(0.0));
        let frames = samples.len() / source_channels;
        let target = Played {
            gains: [left, right, gain],
            step,
        };
        let from = played.unwrap_or(if *rising {
            Played {
                gains: [0.0; 3],
                step,
            }
        } else {
            target
        });
        let out: &mut [f32] = if muffling && !*unmuffled {
            &mut bus
        } else {
            &mut *data
        };
        if plain_fx {
            fx.mark_started_plain();
            if let Some((bank, voice)) = headphone {
                if gain == 0.0 && from.gains[2] == 0.0 && !voice.ringing() {
                    advance_inaudible(position, state, looping, frames, buffer_frames, step);
                    *played = Some(target);
                } else {
                    *played = Some(voice.mix(
                        bank, position, state, looping, samples, out, from, target, GAIN_GLIDE,
                    ));
                }
                continue;
            }
            if from != target {
                // A new volume or pitch since the last buffer: glide to it frame by frame.
                *played = Some(mix_gliding(
                    position,
                    state,
                    looping,
                    samples,
                    source_channels,
                    frames,
                    out,
                    channels,
                    from,
                    target,
                    [GAIN_GLIDE, PITCH_GLIDE],
                    rate,
                ));
                continue;
            }
            *played = Some(target);
            let inaudible = if channels >= 2 {
                left == 0.0 && right == 0.0
            } else {
                gain == 0.0
            };
            if inaudible {
                advance_inaudible(position, state, looping, frames, buffer_frames, step);
                continue;
            }
            mix_channel(
                position,
                state,
                looping,
                samples,
                source_channels,
                frames,
                out,
                channels,
                left,
                right,
                gain,
                step,
            );
        } else {
            let mut fx_buf = fx.begin_block(*effects, callback_frames, rate);
            let mut send_slices = mixer.reverbs.slices(*owner, &fx_buf, buffer_frames);
            let src = fx::FxMixSource {
                position,
                state,
                looping,
                samples,
                source_channels,
                frames,
            };
            let dest = fx::FxMixDest {
                out,
                channels,
                reverb_sends: &mut send_slices,
            };
            if from != target {
                *played = Some(fx::mix_fx_gliding(
                    src,
                    dest,
                    fx::FxGlide {
                        from,
                        to: target,
                        glide: [GAIN_GLIDE, PITCH_GLIDE],
                        rate,
                    },
                    fx,
                    &mut fx_buf,
                ));
            } else {
                *played = Some(target);
                fx::mix_fx_channel(src, dest, [left, right, gain], step, fx, &mut fx_buf);
            }
            fx.finish_block(fx_buf, last);
        }
    }
    let mut released = std::mem::take(&mut mixer.released);
    released.retain_mut(|r| {
        let out: &mut [f32] = if muffling && r.muffled {
            &mut bus
        } else {
            &mut *data
        };
        let frames = r.samples.len() / r.source_channels.max(1);
        let mut state = State::Playing;
        let silence = Played {
            gains: [0.0; 3],
            step: r.played.step,
        };
        if let Some((effects, ref mut voice_fx)) = r.fx {
            let mut fx_buf = voice_fx.begin_block(effects, callback_frames, rate);
            let mut send_slices = mixer.reverbs.slices(r.owner, &fx_buf, buffer_frames);
            r.played = fx::mix_fx_gliding(
                fx::FxMixSource {
                    position: &mut r.position,
                    state: &mut state,
                    looping: r.looping,
                    samples: &r.samples,
                    source_channels: r.source_channels,
                    frames,
                },
                fx::FxMixDest {
                    out,
                    channels,
                    reverb_sends: &mut send_slices,
                },
                fx::FxGlide {
                    from: r.played,
                    to: silence,
                    glide: [RELEASE_GLIDE, PITCH_GLIDE],
                    rate,
                },
                voice_fx,
                &mut fx_buf,
            );
            voice_fx.finish_block(fx_buf, last);
            return state == State::Playing && r.played != silence;
        }
        if let Some((bank, voice)) = bank.zip(r.binaural.as_deref_mut()) {
            r.played = voice.mix(
                bank,
                &mut r.position,
                &mut state,
                r.looping,
                &r.samples,
                out,
                r.played,
                silence,
                RELEASE_GLIDE,
            );
            return state == State::Playing && (r.played != silence || voice.ringing());
        }
        r.played = mix_gliding(
            &mut r.position,
            &mut state,
            r.looping,
            &r.samples,
            r.source_channels,
            frames,
            out,
            channels,
            r.played,
            silence,
            [RELEASE_GLIDE, PITCH_GLIDE],
            rate,
        );
        state == State::Playing && r.played != silence
    });
    mixer.released = released;
    let reverb_out: &mut [f32] = if muffling { &mut bus } else { data };
    mixer.reverbs.run(buffer_frames, reverb_out, channels, rate);
    // Client mod audio streams (`ClientHost::open_audio_stream`): mix into the muffled bus when
    // muffling is active so `muffle_sounds` covers streams as well.
    if !mixer.mod_streams.is_empty() {
        let mix_ctx = streams::StreamMixCtx {
            channels,
            output_rate: rate,
            category_gains: &mixer.stream_category_gains,
            mod_gain: horizon_hooks::sound::mod_audio_gain(),
            listener: listener_pos,
        };
        let out = if muffling { &mut bus } else { &mut *data };
        for voice in &mut mixer.mod_streams {
            voice.mix(out, &mix_ctx, &mut primary_basis, || {
                basis(listener_yaw, listener_pitch)
            });
        }
    }
    if muffling {
        mixer.muffle.apply(&bus, data, channels, rate);
    } else {
        // Off: the next muffle starts from silence, not from the last one's filter.
        mixer.muffle.current = [0.0; 2];
        mixer.muffle.stages = [[0.0; 2]; 2];
    }
    mixer.muffle.bus = bus;
}
/// Mixes a channel while its levels and speed glide from `from` to `to` (one-pole, time
/// constants `glide` = `[levels, speed]` in seconds), as `mix_channel` mixes a settled one.
/// Answers where it got to; a glide within `SETTLED` of its target arrives.
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
fn mix_gliding(
    position: &mut f64,
    state: &mut State,
    looping: bool,
    samples: &[f32],
    source_channels: usize,
    frames: usize,
    out: &mut [f32],
    channels: usize,
    from: Played,
    to: Played,
    glide: [f32; 2],
    rate: u32,
) -> Played {
    let rate = rate.max(1) as f32;
    let [k_gain, k_step] = glide.map(|seconds| 1.0 - (-1.0 / (seconds * rate)).exp());
    let mut gains = from.gains;
    let mut step = from.step;
    for frame in out.chunks_mut(channels) {
        for (g, t) in gains.iter_mut().zip(to.gains) {
            *g += (t - *g) * k_gain;
        }
        step += (to.step - step) * f64::from(k_step);
        let mut i = *position as usize;
        if i + 1 >= frames {
            if looping && frames > 1 {
                *position = 0.0;
                i = 0;
            } else {
                *state = State::Stopped;
                break;
            }
        }
        let t = (*position - i as f64) as f32;
        let [left, right, gain] = gains;
        if source_channels > 1 {
            let l = samples[i * 2] + (samples[(i + 1) * 2] - samples[i * 2]) * t;
            let r = samples[i * 2 + 1] + (samples[(i + 1) * 2 + 1] - samples[i * 2 + 1]) * t;
            if channels >= 2 {
                frame[0] += l * left;
                frame[1] += r * right;
            } else {
                frame[0] += (l + r) * 0.5 * gain;
            }
        } else {
            let s = samples[i] + (samples[i + 1] - samples[i]) * t;
            if channels >= 2 {
                frame[0] += s * left;
                frame[1] += s * right;
            } else {
                frame[0] += s * gain;
            }
        }
        *position += step;
    }
    let arrived = gains
        .iter()
        .zip(to.gains)
        .all(|(g, t)| (g - t).abs() < SETTLED)
        && (step - to.step).abs() < 1e-6;
    if arrived { to } else { Played { gains, step } }
}
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
fn advance_inaudible(
    position: &mut f64,
    state: &mut State,
    looping: bool,
    frames: usize,
    buffer_frames: usize,
    step: f64,
) {
    // As the mixing loop: a sound of one frame or none stops, looping or not.
    if !looping || frames <= 1 {
        // `frames` may be 0: no `frames - 1` in usize. A step of 0 never
        // reaches the end, as in the mixing loop.
        let needed = frames as f64 - 1.0 - *position;
        if needed <= 0.0 {
            *state = State::Stopped;
        } else if step > 0.0 {
            let steps_to_stop = needed / step;
            if (buffer_frames as f64) >= steps_to_stop {
                *state = State::Stopped;
            } else {
                *position += step * (buffer_frames as f64);
            }
        }
    } else {
        let limit = (frames - 1) as f64;
        if *position >= 0.0
            && step >= 0.0
            && *position + step * (buffer_frames as f64) < limit - 1e-6
        {
            *position += step * (buffer_frames as f64);
        } else {
            for _ in 0..buffer_frames {
                let i = *position as usize;
                if i + 1 >= frames {
                    *position = 0.0;
                }
                *position += step;
            }
        }
    }
}
