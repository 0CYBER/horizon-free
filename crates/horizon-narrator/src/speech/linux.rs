//! `NarratorLinux`: flite's `cmu_us_kal16` voice, from the system's
//! `libflite` and `libflite_cmu_us_kal16`, opened at run time as JNA does (a
//! system without flite has no narrator, the game still runs).
use libloading::os::unix::{Library, RTLD_GLOBAL, RTLD_LAZY};

use std::ffi::{CString, c_char, c_int, c_void};
use std::sync::Arc;

use super::linux_split::units;

/// `cst_voice`, `cst_utterance` and `cst_wave`, only ever handled by pointer.
type Voice = c_void;
type Utterance = c_void;
type Wave = c_void;

pub(super) struct Flite {
    library: FliteLibrary,
    voice: *mut Voice,
    queue: Arc<super::Queue>,
}

/// `FliteLibrary` and `FliteLibrary.CmuUsKal16`: flite's functions, kept with
/// the libraries that hold them.
struct FliteLibrary {
    _flite: Library,
    _cmu_us_kal16: Library,
    synth_text: unsafe extern "C" fn(*const c_char, *mut Voice) -> *mut Utterance,
    utt_wave: unsafe extern "C" fn(*mut Utterance) -> *mut Wave,
    play_wave: unsafe extern "C" fn(*mut Wave) -> c_int,
    wave_rescale: unsafe extern "C" fn(*mut Wave, c_int),
    delete_utterance: unsafe extern "C" fn(*mut Utterance),
}

impl Flite {
    /// Load flite and register the voice on the thread that will play it.
    pub(super) fn open(queue: Arc<super::Queue>) -> Result<Flite, String> {
        // SAFETY: each symbol is looked up as the type flite declares it with
        // (`flite.h`, `cst_wave.h`, `cst_utterance.h`, `audio.h`), and the
        // pointers are kept no longer than the libraries they point into.
        let (library, voice) = unsafe {
            // `FliteLibrary.loadNative`: the library and all its functions.
            let flite = load("flite")?;
            let init = function::<unsafe extern "C" fn() -> c_int>(&flite, b"flite_init\0")
                .map_err(failed("flite"))?;
            let synth_text = function(&flite, b"flite_synth_text\0").map_err(failed("flite"))?;
            let utt_wave = function(&flite, b"utt_wave\0").map_err(failed("flite"))?;
            let play_wave = function(&flite, b"play_wave\0").map_err(failed("flite"))?;
            let wave_rescale = function(&flite, b"cst_wave_rescale\0").map_err(failed("flite"))?;
            let delete_utterance =
                function(&flite, b"delete_utterance\0").map_err(failed("flite"))?;
            // `CmuUsKal16.loadNative`.
            let cmu_us_kal16 = load("flite_cmu_us_kal16")?;
            let register = function::<unsafe extern "C" fn(*const c_char) -> *mut Voice>(
                &cmu_us_kal16,
                b"register_cmu_us_kal16\0",
            )
            .map_err(failed("flite_cmu_us_kal16"))?;
            let library = FliteLibrary {
                _flite: flite,
                _cmu_us_kal16: cmu_us_kal16,
                synth_text,
                utt_wave,
                play_wave,
                wave_rescale,
                delete_utterance,
            };
            let rc = init();
            if rc != 0 {
                return Err(format!("flite returned code {rc}"));
            }
            let voice = register(std::ptr::null());
            if voice.is_null() {
                return Err("flite_cmu_us_kal16 failed to register".into());
            }
            (library, voice)
        };
        Ok(Flite {
            library,
            voice,
            queue,
        })
    }
}

/// `NativeLibrary.getInstance(name)`: `lib<name>.so`, then the versioned
/// name the runtime packages ship (`libflite1` has no unversioned link),
/// opened with JNA's flags (`RTLD_LAZY | RTLD_GLOBAL`).
fn load(name: &str) -> Result<Library, String> {
    let mut error = None;
    for file in [format!("lib{name}.so"), format!("lib{name}.so.1")] {
        // SAFETY: flite's libraries run no initialisers that need more than
        // the C runtime.
        match unsafe { Library::open(Some(&file), RTLD_LAZY | RTLD_GLOBAL) } {
            Ok(library) => return Ok(library),
            Err(e) => error = Some(e),
        }
    }
    Err(format!(
        "Failed to load library {name}: {}",
        error.map_or_else(String::new, |e| e.to_string())
    ))
}

/// JNA's `Native.register` fails as the library does when a function is
/// missing.
fn failed(name: &'static str) -> impl Fn(libloading::Error) -> String {
    move |e| format!("Failed to load library {name}: {e}")
}

/// A function of `library`, as a plain pointer.
///
/// # Safety
/// `T` must be the function's type, and the pointer must not outlive
/// `library`.
unsafe fn function<T: Copy>(library: &Library, symbol: &[u8]) -> Result<T, libloading::Error> {
    // SAFETY: the caller's.
    unsafe { library.get::<T>(symbol).map(|f| *f) }
}

impl super::Speech for Flite {
    /// `play_wave` blocks until the current piece ends. Split lazily so an
    /// interruption can skip the rest without queuing individual pieces.
    fn say(&mut self, message: &str, _: bool, volume: f32) {
        let library = &self.library;
        for unit in units(message) {
            if self.queue.interrupted() {
                break;
            }
            // JNA hands flite the string up to its first NUL.
            let text = CString::new(unit.split('\0').next().unwrap_or_default())
                .expect("cut at the first NUL");
            // SAFETY: the functions are flite's, alive with `library`; the text
            // is a C string that outlives the call; the wave belongs to the
            // utterance, which is deleted last. A null utterance or wave (flite
            // failed to synthesise) is not handed on.
            unsafe {
                let utterance = (library.synth_text)(text.as_ptr(), self.voice);
                if utterance.is_null() {
                    continue;
                }
                let wave = (library.utt_wave)(utterance);
                if !wave.is_null() {
                    if volume != 1.0 {
                        (library.wave_rescale)(wave, (volume * 65536.0) as c_int);
                    }
                    (library.play_wave)(wave);
                }
                (library.delete_utterance)(utterance);
            }
        }
    }

    // The piece in progress has finished by the time the worker reaches Clear.
    fn clear(&mut self) {}
}
