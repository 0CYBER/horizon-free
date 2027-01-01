//! The phone's audio session: how iOS treats the game's sound.

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{class, msg_send};
use objc2_foundation::{NSError, NSString};

#[link(name = "AVFAudio", kind = "framework")]
unsafe extern "C" {
    static AVAudioSessionCategoryPlayback: Option<&'static NSString>;
}

/// Plays the game's sound in Silent Mode too. iOS mutes it there unless the app asks for the
/// playback category, before its first sound.
pub fn play_in_silent_mode() {
    // SAFETY: the constant is set by the system framework that defines it, and the calls have
    // the documented argument and return types; an error is only written when one is returned.
    unsafe {
        let session: Retained<AnyObject> = msg_send![class!(AVAudioSession), sharedInstance];
        let Some(playback) = AVAudioSessionCategoryPlayback else {
            eprintln!("Horizon: iOS has no playback sound category");
            return;
        };
        let set: Result<(), Retained<NSError>> =
            msg_send![&*session, setCategory: playback, error: _];
        if let Err(e) = set {
            eprintln!("Horizon: iOS refused the playback sound category: {e:?}");
        }
        let active: Result<(), Retained<NSError>> = msg_send![&*session, setActive: true, error: _];
        if let Err(e) = active {
            eprintln!("Horizon: iOS didn't give the game the sound: {e:?}");
        }
    }
}
