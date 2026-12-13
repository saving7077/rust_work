//! 영어/일본어 SRT -> 한국어 SRT 번역 (Gemini). Python `gemini_srt` 패키지의 Rust 포팅.

pub mod gemini_api;
pub mod models;
pub mod srt;
pub mod store;
pub mod translator;
