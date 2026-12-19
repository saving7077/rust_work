//! Rust-only Android QR scanner.
//!
//! Platform-independent logic (decoder, history, settings, URL check, animation math) builds
//! everywhere so it can be unit-tested on the host. The UI, JNI and camera code is Android-only.
//! `unsafe` is denied crate-wide and re-allowed only inside `native`.
#![deny(unsafe_code)]

// Platform independent (host-testable).
pub mod anim;
pub mod decode;
pub mod frame;
pub mod history;
pub mod result;
pub mod settings;

// Android only.
#[cfg(target_os = "android")]
pub mod actions;
#[cfg(target_os = "android")]
#[allow(unsafe_code)]
pub mod native;
#[cfg(target_os = "android")]
pub mod perm;
#[cfg(target_os = "android")]
pub mod ui;
