//! Clipboard, "open URL" and "open app settings" through JNI (safe code).

use android_activity::AndroidApp;
use jni::{
    Env, JValue, jni_sig, jni_str,
    errors::Result as JniResult,
    objects::{JObject, JString},
};

use crate::{native::jni_env::with_activity, result::as_http_url};

/// Must match `package` in `[package.metadata.android]` of Cargo.toml.
pub const PACKAGE: &str = "dev.rustwork.qrscanner";

/// Copies `text` to the system clipboard. Returns whether it succeeded.
pub fn copy_to_clipboard(app: &AndroidApp, text: &str) -> bool {
    with_activity(app, |env, activity| {
        let service = JString::new(env, "clipboard")?;
        let manager = env
            .call_method(
                activity,
                jni_str!("getSystemService"),
                jni_sig!("(Ljava/lang/String;)Ljava/lang/Object;"),
                &[JValue::Object(&service)],
            )?
            .into_object()?;
        if manager.is_null() {
            return Ok(false);
        }
        let label = JString::new(env, "QR")?;
        let content = JString::new(env, text)?;
        let clip = env
            .call_static_method(
                jni_str!("android/content/ClipData"),
                jni_str!("newPlainText"),
                jni_sig!("(Ljava/lang/CharSequence;Ljava/lang/CharSequence;)Landroid/content/ClipData;"),
                &[JValue::Object(&label), JValue::Object(&content)],
            )?
            .into_object()?;
        env.call_method(
            &manager,
            jni_str!("setPrimaryClip"),
            jni_sig!("(Landroid/content/ClipData;)V"),
            &[JValue::Object(&clip)],
        )?
        .into_void()?;
        Ok(true)
    })
    .unwrap_or(false)
}

/// Closes the activity (what the system Back button normally does on the root screen).
pub fn finish_activity(app: &AndroidApp) -> bool {
    with_activity(app, |env, activity| {
        env.call_method(activity, jni_str!("finish"), jni_sig!("()V"), &[])?.into_void()?;
        Ok(true)
    })
    .unwrap_or(false)
}

/// Vibrates for `ms` milliseconds (needs the VIBRATE permission). Returns whether it worked.
pub fn vibrate(app: &AndroidApp, ms: i64) -> bool {
    with_activity(app, |env, activity| {
        let name = JString::new(env, "vibrator")?;
        let vibrator = env
            .call_method(
                activity,
                jni_str!("getSystemService"),
                jni_sig!("(Ljava/lang/String;)Ljava/lang/Object;"),
                &[JValue::Object(&name)],
            )?
            .into_object()?;
        if vibrator.is_null() {
            return Ok(false);
        }
        env.call_method(&vibrator, jni_str!("vibrate"), jni_sig!("(J)V"), &[JValue::Long(ms)])?.into_void()?;
        Ok(true)
    })
    .unwrap_or(false)
}

/// Opens an http(s) URL in the default browser. Anything else is refused.
pub fn open_url(app: &AndroidApp, url: &str) -> bool {
    match as_http_url(url) {
        Some(url) => start_view_intent(app, "android.intent.action.VIEW", url),
        None => false,
    }
}

/// Opens this app's system settings page (where the user can re-enable the camera permission).
pub fn open_app_settings(app: &AndroidApp) -> bool {
    start_view_intent(
        app,
        "android.settings.APPLICATION_DETAILS_SETTINGS",
        &format!("package:{PACKAGE}"),
    )
}

/// `startActivity(new Intent(action, Uri.parse(uri)))`.
fn start_view_intent(app: &AndroidApp, action: &str, uri: &str) -> bool {
    with_activity(app, |env, activity| {
        let intent = new_intent(env, action, uri)?;
        env.call_method(
            activity,
            jni_str!("startActivity"),
            jni_sig!("(Landroid/content/Intent;)V"),
            &[JValue::Object(&intent)],
        )?
        .into_void()?;
        Ok(true)
    })
    .unwrap_or(false)
}

fn new_intent<'local>(env: &mut Env<'local>, action: &str, uri: &str) -> JniResult<JObject<'local>> {
    let juri = JString::new(env, uri)?;
    let parsed = env
        .call_static_method(
            jni_str!("android/net/Uri"),
            jni_str!("parse"),
            jni_sig!("(Ljava/lang/String;)Landroid/net/Uri;"),
            &[JValue::Object(&juri)],
        )?
        .into_object()?;
    let jaction = JString::new(env, action)?;
    env.new_object(
        jni_str!("android/content/Intent"),
        jni_sig!("(Ljava/lang/String;Landroid/net/Uri;)V"),
        &[JValue::Object(&jaction), JValue::Object(&parsed)],
    )
}

/// System bar + display cutout insets in physical pixels as `[left, top, right, bottom]`.
///
/// The window is drawn edge to edge, so the UI needs these to avoid the status bar, cutout and
/// navigation bar. `None` if the Java side could not be queried.
pub fn system_insets(app: &AndroidApp) -> Option<[f32; 4]> {
    with_activity(app, |env, activity| {
        let window = env
            .call_method(activity, jni_str!("getWindow"), jni_sig!("()Landroid/view/Window;"), &[])?
            .into_object()?;
        let decor = env
            .call_method(&window, jni_str!("getDecorView"), jni_sig!("()Landroid/view/View;"), &[])?
            .into_object()?;
        let insets = env
            .call_method(
                &decor,
                jni_str!("getRootWindowInsets"),
                jni_sig!("()Landroid/view/WindowInsets;"),
                &[],
            )?
            .into_object()?;
        if insets.is_null() {
            return Ok([0.0; 4]); // not attached to a window yet
        }
        match insets_api30(env, &insets) {
            Ok(v) => Ok(v),
            Err(e) => {
                // API < 30 has no `getInsets(int)`; fall back to the deprecated accessors.
                log::info!("getInsets unavailable ({e}), using legacy accessors");
                env.exception_clear();
                insets_legacy(env, &insets)
            }
        }
    })
}

/// `WindowInsets.getInsets(Type.systemBars() | Type.displayCutout())` (API 30+).
fn insets_api30(env: &mut Env<'_>, window_insets: &JObject<'_>) -> JniResult<[f32; 4]> {
    let mut mask = 0;
    for kind in [jni_str!("systemBars"), jni_str!("displayCutout")] {
        mask |= env
            .call_static_method(jni_str!("android/view/WindowInsets$Type"), kind, jni_sig!("()I"), &[])?
            .into_int()?;
    }
    let insets = env
        .call_method(
            window_insets,
            jni_str!("getInsets"),
            jni_sig!("(I)Landroid/graphics/Insets;"),
            &[JValue::Int(mask)],
        )?
        .into_object()?;
    let mut out = [0.0f32; 4];
    for (slot, field) in out.iter_mut().zip([jni_str!("left"), jni_str!("top"), jni_str!("right"), jni_str!("bottom")]) {
        *slot = env.get_field(&insets, field, jni_sig!("I"))?.into_int()? as f32;
    }
    Ok(out)
}

/// `getSystemWindowInsetLeft/Top/Right/Bottom()` (deprecated, works below API 30).
fn insets_legacy(env: &mut Env<'_>, window_insets: &JObject<'_>) -> JniResult<[f32; 4]> {
    let mut out = [0.0f32; 4];
    for (slot, name) in out.iter_mut().zip([
        jni_str!("getSystemWindowInsetLeft"),
        jni_str!("getSystemWindowInsetTop"),
        jni_str!("getSystemWindowInsetRight"),
        jni_str!("getSystemWindowInsetBottom"),
    ]) {
        *slot = env.call_method(window_insets, name, jni_sig!("()I"), &[])?.into_int()? as f32;
    }
    Ok(out)
}
