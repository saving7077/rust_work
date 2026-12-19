//! JNI access to the running `Activity` (safe wrapper around the one unsafe step).

use android_activity::AndroidApp;
use jni::{
    Env, JavaVM,
    errors::Result as JniResult,
    objects::{Global, JObject},
};

/// Runs `f` on the current thread, attached to the JVM, with the Activity as `&JObject`.
///
/// Returns `None` (after logging) when the VM is unavailable or `f`/attaching failed, so
/// callers can treat every JNI problem as "did not work" instead of crashing.
pub fn with_activity<R>(
    app: &AndroidApp,
    f: impl FnOnce(&mut Env<'_>, &JObject<'_>) -> JniResult<R>,
) -> Option<R> {
    // The VM singleton is initialised by android-activity (same `jni` 0.22 crate instance),
    // so no raw VM pointer has to be touched here.
    let vm = match JavaVM::singleton() {
        Ok(vm) => vm,
        Err(e) => {
            log::error!("JavaVM::singleton failed: {e}");
            return None;
        }
    };
    let raw_activity = app.activity_as_ptr() as jni::sys::jobject;

    let result = vm.attach_current_thread(|env| -> JniResult<R> {
        // SAFETY: `activity_as_ptr()` returns an *unowned JNI global reference* to the
        // Activity that stays valid as long as `app` (borrowed for this whole call) is alive.
        // `as_cast_raw` only borrows it: the returned `Cast` neither deletes the reference
        // on drop nor outlives `raw_activity`. It also verifies at runtime that the object
        // really is a `java.lang.Object`, and the pointer is never null for a running app.
        let activity = unsafe { env.as_cast_raw::<Global<JObject>>(&raw_activity)? };
        f(env, &activity)
    });

    match result {
        Ok(v) => Some(v),
        Err(e) => {
            log::error!("JNI call failed: {e}");
            None
        }
    }
}
