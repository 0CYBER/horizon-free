use super::*;
use mod_api::prelude::*;
use mod_api::{
    AudioRefusal, AudioStreamRef, AudioStreamSource, AudioStreamState, CaptureRefusal, CaptureSpec,
    MicrophonePermission, MicrophoneRef, SoundSource, StreamPlacement, StreamSpec,
    SyntheticMicrophone,
};
use std::sync::Mutex;

struct FakeStream {
    calls: Arc<Mutex<Vec<String>>>,
    stopped: Mutex<bool>,
    channels: u16,
}

impl Drop for FakeStream {
    fn drop(&mut self) {
        self.stop();
    }
}

impl AudioStreamSource for FakeStream {
    fn push(&self, samples: &[i16]) -> u32 {
        if *self.stopped.lock().unwrap() {
            return 0;
        }
        self.calls
            .lock()
            .unwrap()
            .push(format!("push {}", samples.len()));
        samples.len() as u32 / u32::from(self.channels)
    }
    fn set_placement(&self, placement: StreamPlacement) -> bool {
        if *self.stopped.lock().unwrap() {
            return false;
        }
        self.calls
            .lock()
            .unwrap()
            .push(format!("placement {placement:?}"));
        true
    }
    fn set_volume(&self, volume: f32) -> bool {
        if *self.stopped.lock().unwrap() {
            return false;
        }
        self.calls
            .lock()
            .unwrap()
            .push(format!("volume {volume:.2}"));
        true
    }
    fn state(&self) -> AudioStreamState {
        if *self.stopped.lock().unwrap() {
            AudioStreamState::Stopped
        } else {
            AudioStreamState::Playing
        }
    }
    fn buffered_ms(&self) -> u32 {
        if *self.stopped.lock().unwrap() { 0 } else { 42 }
    }
    fn stop(&self) {
        *self.stopped.lock().unwrap() = true;
        self.calls.lock().unwrap().push("stop".into());
    }
}

struct Client {
    calls: Arc<Mutex<Vec<String>>>,
}

impl mod_api::Host for Client {}
mod_api::impl_host_areas!(Client);
impl mod_api::ClientHost for Client {}
mod_api::impl_client_host_areas!(Client, except(audio));
impl AudioClientHost for Client {
    fn open_audio_stream(&self, spec: &StreamSpec) -> Result<AudioStreamRef, AudioRefusal> {
        Ok(Arc::new(FakeStream {
            calls: self.calls.clone(),
            stopped: Mutex::new(false),
            channels: spec.channels,
        }))
    }
    fn microphone_permission(&self) -> MicrophonePermission {
        MicrophonePermission::Granted
    }
    fn request_microphone_permission(&self) -> MicrophonePermission {
        MicrophonePermission::Granted
    }
    fn open_microphone_capture(&self, spec: &CaptureSpec) -> Result<MicrophoneRef, CaptureRefusal> {
        spec.validate().map_err(CaptureRefusal::InvalidSpec)?;
        Ok(Arc::new(SyntheticMicrophone::new(vec![7, 8, 9])))
    }
}

#[test]
fn audio_stream_round_trips_and_refuses_wrong_phase_by_name() {
    mod_api::__private::initialize().unwrap();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let mut client = Client {
        calls: calls.clone(),
    };
    let mut frame = boundary::Frame::default();
    frame.set_client_host_mut(&mut client);
    let mut cx = Box::new(boundary::Cx::default());
    cx.frames.push(frame);
    let pointer = &mut *cx as *mut boundary::Cx;
    // SAFETY: client and cx remain live for this synchronous transport.
    let transport = unsafe { host_dispatch::transport(pointer) };
    let _transport = TransportScope(None);
    guest::set_transport(Some(transport));
    let _guest = guest::resource_scope();

    let spec = StreamSpec::new(48_000, 2, SoundSource::Voice);

    // Wrong phase returns AudioRefusal::Unavailable across Wire instead of trapping.
    {
        let _phase =
            mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::Registration);
        assert_eq!(
            guest::Guest.open_audio_stream(&spec).unwrap_err(),
            AudioRefusal::Unavailable
        );
    }

    // World phase opens a held stream handle; put_owned must not stop it on transfer.
    {
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let handle = guest::Guest.open_audio_stream(&spec).unwrap();
        assert_eq!(handle.state(), AudioStreamState::Playing);
        assert_eq!(handle.buffered_ms(), 42);
        assert_eq!(handle.push(&[100, -100, 200, -200]), 2);
        assert!(handle.set_volume(0.75));
        assert!(handle.set_placement(StreamPlacement::At {
            position: [1.0, 2.0, 3.0],
            range: 24.0,
        }));
        drop(handle);
    }

    // The microphone handle crosses the same boundary: open returns a held
    // source whose poll returns the synthetic samples by value.
    {
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        assert_eq!(
            guest::Guest.microphone_permission(),
            MicrophonePermission::Granted
        );
        let mic = guest::Guest
            .open_microphone_capture(&CaptureSpec::new(48_000))
            .unwrap();
        assert!(mic.running());
        assert_eq!(mic.poll(3), [7, 8, 9]);
        mic.stop();
        assert!(!mic.running());
        assert_eq!(mic.poll(3), Vec::<i16>::new());
    }

    let calls = calls.lock().unwrap().clone();
    assert_eq!(
        calls,
        vec![
            "push 4",
            "volume 0.75",
            "placement At { position: [1.0, 2.0, 3.0], range: 24.0 }",
            "stop",
        ]
    );
}
