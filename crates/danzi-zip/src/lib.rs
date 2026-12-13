//! Danzi ZIP — ZIP / 7z / TAR(.gz/.bz2/.xz) / RAR / EGG 압축 프로그램 (Python `pyarchiver`의 Rust 포팅).

pub mod core;
pub mod egg;
pub mod ipc;
pub mod jobs;
pub mod ops;
pub mod rar;
pub mod sevenz;
pub mod shell;
pub mod tarfmt;
pub mod zipfmt;

pub use core::*;
pub use ops::{create_archive, extract_archive, list_entries, test_archive};
