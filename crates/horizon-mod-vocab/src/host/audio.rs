//! Host method declarations; access defaults and game forwarders are generated.
use crate::*;
/// The client host's methods of the `audio` area, implemented by the game and reached through [`crate::ClientHost`].
#[horizon_mod_api_macros::host_area]
pub trait AudioClientHost {
    /// Side: client.
    /// Opens a continuous PCM audio stream played through the game's mixer according to `spec`.
    ///
    /// The returned [`AudioStreamRef`] is `Send`: a native mod may push interleaved signed 16-bit
    /// PCM samples from any thread without waiting on the game thread, while a wasm mod holds it
    /// as a resource handle. Dropping the last handle stops the stream and releases its buffer.
    ///
    /// Up to 32 streams may be open per mod and 64 across all mods. Returns [`AudioRefusal`] when
    /// `spec` is invalid, a stream limit is reached, audio output is unavailable, or the call is
    /// made from a disallowed phase, server, restricted host, or without a calling mod.
    #[access(ClientSetup)]
    fn open_audio_stream(
        &self,
        _spec: &StreamSpec,
    ) -> Result<std::sync::Arc<dyn AudioStreamSource>, AudioRefusal>;

    /// Side: client.
    /// Current microphone permission state for the calling mod. The mod declares
    /// `[native] microphone = true` in its manifest; without that declaration this
    /// reads [`MicrophonePermission::Denied`].
    #[access(ClientSetup)]
    fn microphone_permission(&self) -> MicrophonePermission;
    /// Side: client.
    /// Request microphone access. The client has no capture backend yet, so it
    /// shows no prompt and leaves declared callers at [`MicrophonePermission::NotAsked`].
    /// Mod-triggered: call from a settings or voice screen, not every frame.
    #[access(ClientSetup)]
    fn request_microphone_permission(&self) -> MicrophonePermission;
    /// Side: client.
    /// Opens a mono PCM microphone capture stream at `spec.rate`. Frames are polled
    /// from the returned [`MicrophoneRef`]; capture runs only while the stream is
    /// open and permission stays granted, and revocation closes it. Until capture
    /// is supported, valid specs return [`CaptureRefusal::Unavailable`].
    #[access(ClientSetup)]
    fn open_microphone_capture(
        &self,
        _spec: &CaptureSpec,
    ) -> Result<std::sync::Arc<dyn MicrophoneSource>, CaptureRefusal>;
}
