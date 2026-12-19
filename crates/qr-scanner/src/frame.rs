use std::time::Instant;

/// Upright grayscale frame, tightly packed (`gray.len() == width * height`).
pub struct Frame {
    pub width: usize,
    pub height: usize,
    pub gray: Vec<u8>,
    pub seq: u64,
    /// When the frame left the camera (used to log scan latency).
    pub captured: Instant,
}
