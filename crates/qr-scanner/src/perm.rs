//! Runtime permission helpers via JNI (safe code; the unsafe part is in `native::jni_env`).
//!
//! NativeActivity has no Rust callback for `onRequestPermissionsResult`, so callers poll
//! [`has_permission`]. Every JNI failure degrades to "not granted" instead of crashing.

use android_activity::AndroidApp;
use jni::{
    JValue, jni_sig, jni_str,
    objects::{JObjectArray, JString},
};

use crate::native::jni_env::with_activity;

pub const CAMERA: &str = "android.permission.CAMERA";

/// `Activity.checkSelfPermission(perm) == PERMISSION_GRANTED (0)`.
pub fn has_permission(app: &AndroidApp, perm: &str) -> bool {
    with_activity(app, |env, activity| {
        let name = JString::new(env, perm)?;
        let granted = env
            .call_method(
                activity,
                jni_str!("checkSelfPermission"),
                jni_sig!("(Ljava/lang/String;)I"),
                &[JValue::Object(&name)],
            )?
            .into_int()?;
        Ok(granted == 0)
    })
    .unwrap_or(false)
}

/// `Activity.requestPermissions(new String[]{perm}, 1)`. Shows the system dialog unless the
/// user previously chose "don't ask again" (then Android denies immediately).
pub fn request_permission(app: &AndroidApp, perm: &str) {
    with_activity(app, |env, activity| {
        let name = JString::new(env, perm)?;
        let permissions = JObjectArray::<JString>::new(env, 1, &name)?;
        env.call_method(
            activity,
            jni_str!("requestPermissions"),
            jni_sig!("([Ljava/lang/String;I)V"),
            &[JValue::Object(&permissions), JValue::Int(1)],
        )?
        .into_void()
    });
}
