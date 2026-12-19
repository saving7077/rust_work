//! The ONLY place in this crate that contains `unsafe` code.
//!
//! The crate root has `#![deny(unsafe_code)]`; this module opts back in. Everything
//! outside of `native` (UI, permission/clipboard/URL logic, decoder, history) is safe Rust
//! and talks to the platform through the safe functions exported from here.
//!
//! * `jni_env`  – turns android-activity's raw pointers into JNI references.
//! * `camera`   – NDK Camera2 / AImageReader FFI, one small RAII type per native handle.
//! * `entry`    – the `android_main` symbol the NativeActivity glue looks up.

pub mod camera;
pub mod entry;
pub mod jni_env;
