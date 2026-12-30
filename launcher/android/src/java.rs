//! `LauncherActivity`, the app's Java side: the keyboard, the clipboard, other apps and their files.

use android_activity::{AndroidApp, AndroidAppWaker};
use jni::objects::{JClass, JObject, JObjectArray, JString, JValue};
use jni::{JNIEnv, NativeMethod};
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

/// What the activity tells the window's thread.
pub(crate) enum Told {
    /// The phone's keyboard: so many backspaces, then the text.
    Typed(i32, String),
    Enter,
    /// Where the surface is in the activity's window, whose touches come here.
    Placed(i32, i32),
    /// The files chosen for [`pick`]'s number; none when the player went back.
    Picked(i64, Vec<PathBuf>),
}

static APP: OnceLock<(AndroidApp, AndroidAppWaker)> = OnceLock::new();
static TOLD: Mutex<Vec<Told>> = Mutex::new(Vec::new());
static OPENED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// The files other apps opened with this one since the last call.
pub fn on_opened() -> Vec<PathBuf> {
    std::mem::take(&mut *OPENED.lock().unwrap_or_else(PoisonError::into_inner))
}

pub(crate) fn told() -> Vec<Told> {
    std::mem::take(&mut *TOLD.lock().unwrap_or_else(PoisonError::into_inner))
}

fn tell(told: Told) {
    TOLD.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(told);
    wake();
}

fn wake() {
    if let Some((_, waker)) = APP.get() {
        waker.wake();
    }
}

pub(crate) fn start(app: &AndroidApp) {
    let _ = APP.set((app.clone(), app.create_waker()));
    activity(|env, activity| {
        let class = env.get_object_class(activity)?;
        let method = |name: &str, sig: &str, fn_ptr| NativeMethod {
            name: name.into(),
            sig: sig.into(),
            fn_ptr,
        };
        // LauncherActivity declares each as a static native method of this signature.
        env.register_native_methods(
            &class,
            &[
                method("typed", "(ILjava/lang/String;)V", typed as *mut _),
                method("enter", "()V", enter as *mut _),
                method("placed", "(II)V", placed as *mut _),
                method("picked", "(J[Ljava/lang/String;)V", picked as *mut _),
                method("opened", "(Ljava/lang/String;)V", opened as *mut _),
            ],
        )?;
        env.call_method(activity, "ready", "()V", &[])?.v()
    });
}

/// Runs `call` with the activity; `None` when it fails, which the system's log says.
pub fn activity<T>(
    call: impl FnOnce(&mut JNIEnv, &JObject) -> jni::errors::Result<T>,
) -> Option<T> {
    let (app, _) = APP.get()?;
    // SAFETY: both pointers are android-activity's: the process's Java VM, and a global reference
    // to the activity that lives as long as the app does. The `JObject` doesn't delete it.
    let (vm, activity) = unsafe {
        (
            jni::JavaVM::from_raw(app.vm_as_ptr().cast()).ok()?,
            JObject::from_raw(app.activity_as_ptr().cast()),
        )
    };
    let mut env = vm.attach_current_thread().ok()?;
    let answer = env.with_local_frame(8, |env| call(env, &activity));
    if answer.is_err() {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
    answer.ok()
}

/// Calls the activity's `name`, which takes one string.
pub(crate) fn say(name: &str, text: &str) {
    activity(|env, activity| {
        let text = env.new_string(text)?;
        let args = [JValue::Object(&text)];
        env.call_method(activity, name, "(Ljava/lang/String;)V", &args)?
            .v()
    });
}

pub(crate) fn keyboard(shown: bool) {
    activity(|env, activity| {
        env.call_method(activity, "keyboard", "(Z)V", &[shown.into()])?
            .v()
    });
}

/// Says in a notification what goes on; an empty title when it is done.
pub fn working(title: &str, thousandths: i32) {
    activity(|env, activity| {
        let title = env.new_string(title)?;
        let args = [JValue::Object(&title), thousandths.into()];
        env.call_method(activity, "working", "(Ljava/lang/String;I)V", &args)?
            .v()
    });
}

/// What Android recorded of the game's crash, if it did.
pub fn crash() -> Option<Vec<u8>> {
    activity(|env, activity| {
        let record = env.call_method(activity, "crash", "()[B", &[])?.l()?;
        if record.is_null() {
            return Ok(Vec::new());
        }
        env.convert_byte_array(jni::objects::JByteArray::from(record))
    })
    .filter(|record| !record.is_empty())
}

pub(crate) fn leave() {
    activity(|env, activity| {
        env.call_method(activity, "moveTaskToBack", "(Z)Z", &[true.into()])?
            .z()
    });
}

pub(crate) fn pasted() -> Option<String> {
    activity(|env, activity| {
        let text = env.call_method(activity, "pasted", "()Ljava/lang/String;", &[])?;
        let text = JString::from(text.l()?);
        Ok(if text.is_null() {
            None
        } else {
            Some(env.get_string(&text)?.into())
        })
    })
    .flatten()
}

/// A number for [`pick`].
pub(crate) fn next() -> i64 {
    static COUNT: AtomicI64 = AtomicI64::new(1);
    COUNT.fetch_add(1, Ordering::Relaxed)
}

/// Asks for files, or for a folder; [`Told::Picked`] answers with `id`.
pub(crate) fn pick(id: i64, folder: bool, several: bool) {
    let asked = activity(|env, activity| {
        let args = [id.into(), folder.into(), several.into()];
        env.call_method(activity, "pick", "(JZZ)V", &args)?.v()
    });
    if asked.is_none() {
        tell(Told::Picked(id, Vec::new()));
    }
}

fn string(env: &mut JNIEnv, text: &JString) -> String {
    env.get_string(text).map(Into::into).unwrap_or_default()
}

extern "system" fn typed(mut env: JNIEnv, _: JClass, back: i32, text: JString) {
    let text = string(&mut env, &text);
    tell(Told::Typed(back, text));
}

extern "system" fn enter(_: JNIEnv, _: JClass) {
    tell(Told::Enter);
}

extern "system" fn placed(_: JNIEnv, _: JClass, x: i32, y: i32) {
    tell(Told::Placed(x, y));
}

extern "system" fn picked(mut env: JNIEnv, _: JClass, id: i64, files: JObjectArray) {
    let mut all = Vec::new();
    for i in 0..env.get_array_length(&files).unwrap_or(0) {
        if let Ok(file) = env.get_object_array_element(&files, i) {
            all.push(PathBuf::from(string(&mut env, &JString::from(file))));
        }
    }
    tell(Told::Picked(id, all));
}

extern "system" fn opened(mut env: JNIEnv, _: JClass, file: JString) {
    let file = PathBuf::from(string(&mut env, &file));
    OPENED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(file);
    wake();
}
