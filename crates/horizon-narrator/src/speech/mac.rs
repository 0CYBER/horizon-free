//! `NarratorMac`: AppKit's `NSSpeechSynthesizer`, the voice and rate chosen in
//! the system's spoken content settings.
//! The speech thread pumps the run loop and checks for completion before
//! submitting the next queued message.
//!
//! `crashed` is not ported: vanilla stops narrating for good when a message to
//! the synthesizer throws through its Java bridge. These messages raise no
//! Objective-C exception; one would end the game, as objc2 catches them only
//! with its C exception helper.
#![allow(deprecated)] // NSSpeechSynthesizer, deprecated for AVSpeechSynthesizer; vanilla's.

use objc2::rc::{Retained, autoreleasepool};
use objc2::{AnyThread, msg_send};
use objc2_app_kit::NSSpeechSynthesizer;
use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSRunLoop, NSString};

pub(super) struct Synthesizer {
    synth: Retained<NSSpeechSynthesizer>,
    // AppKit may still be stopping the previous utterance after stopSpeaking.
    replacement: Option<String>,
}

impl Synthesizer {
    /// `NSSpeechSynthesizer alloc` then `init`: the default voice.
    pub(super) fn open() -> Result<Synthesizer, String> {
        // SAFETY: `init` takes no arguments and returns the initialised
        // synthesizer, or nil when it could not be created.
        let synth: Option<Retained<NSSpeechSynthesizer>> =
            unsafe { msg_send![NSSpeechSynthesizer::alloc(), init] };
        let synth = synth.ok_or("Failed to create `NSSpeechSynthesizer`")?;
        Ok(Synthesizer {
            synth,
            replacement: None,
        })
    }
}

impl super::Speech for Synthesizer {
    fn say(&mut self, message: &str, interrupt: bool, volume: f32) {
        autoreleasepool(|_| {
            self.synth.setVolume(volume);
            if interrupt {
                self.clear();
                if self.synth.isSpeaking() {
                    self.replacement = Some(message.to_owned());
                    return;
                }
            }
            self.synth.startSpeakingString(&NSString::from_str(message));
        });
    }

    fn clear(&mut self) {
        self.replacement = None;
        autoreleasepool(|_| self.synth.stopSpeaking());
    }

    fn ready(&mut self) -> bool {
        autoreleasepool(|_| {
            // Lets AppKit deliver what the synthesizer posts to this thread's
            // run loop (vanilla's runs on the game's main thread), without
            // waiting.
            // SAFETY: the current thread's run loop, run in the default mode
            // until a date already past: it handles what is ready and returns.
            unsafe {
                NSRunLoop::currentRunLoop()
                    .runMode_beforeDate(NSDefaultRunLoopMode, &NSDate::distantPast());
            }
            if self.synth.isSpeaking() {
                return false;
            }
            if let Some(message) = self.replacement.take() {
                self.synth
                    .startSpeakingString(&NSString::from_str(&message));
                return false;
            }
            true
        })
    }
}
