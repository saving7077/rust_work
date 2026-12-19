//! QR decoding (`rqrr`, pure Rust) and the background decoder thread.
//!
//! Frames are pushed into a single-slot mailbox: a newer frame replaces an
//! unprocessed older one, so the camera/UI never wait for the decoder and no
//! backlog builds up.

use std::{
    sync::{Arc, Condvar, Mutex, mpsc},
    thread::JoinHandle,
};

use crate::frame::Frame;

/// A decoded QR code and where it sits in the frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Detection {
    pub text: String,
    /// The code's four corners as fractions of the frame (x/width, y/height), in 0..1.
    pub corners: [[f32; 2]; 4],
}

/// Decodes the first readable QR code in a grayscale frame.
pub fn decode(frame: &Frame) -> Option<Detection> {
    decode_frame(frame).0
}

/// Like `decode`, plus whether any QR-shaped grid (finder patterns) was found at all. A blurred
/// code (e.g. while the camera refocuses) is still seen but cannot be decoded.
pub fn decode_frame(frame: &Frame) -> (Option<Detection>, bool) {
    if frame.width == 0 || frame.gray.len() < frame.width * frame.height {
        return (None, false);
    }
    let mut img = rqrr::PreparedImage::prepare_from_greyscale(frame.width, frame.height, |x, y| {
        frame.gray[y * frame.width + x]
    });
    let (w, h) = (frame.width as f32, frame.height as f32);
    let grids = img.detect_grids();
    let seen = !grids.is_empty();
    let found = grids.into_iter().find_map(|g| {
        let (_, text) = g.decode().ok()?;
        let corners = g.bounds.map(|p| [(p.x as f32 / w).clamp(0.0, 1.0), (p.y as f32 / h).clamp(0.0, 1.0)]);
        Some(Detection { text, corners })
    });
    (found, seen)
}

#[derive(Default)]
struct Slot {
    state: Mutex<(Option<Arc<Frame>>, bool)>, // (pending frame, stop)
    cv: Condvar,
}

/// Cheap clonable handle used by the camera thread to hand over frames.
#[derive(Clone)]
pub struct Submitter(Arc<Slot>);

impl Submitter {
    pub fn submit(&self, frame: Arc<Frame>) {
        self.0.state.lock().unwrap().0 = Some(frame);
        self.0.cv.notify_one();
    }
}

pub struct Decoder {
    submitter: Submitter,
    rx: mpsc::Receiver<Detection>,
    /// Last time any QR-shaped grid was in a frame (decodable or not).
    grid_seen: Arc<Mutex<Option<std::time::Instant>>>,
    thread: Option<JoinHandle<()>>,
}

impl Decoder {
    /// `wake` is called (on the worker thread) after a code was decoded.
    pub fn start(wake: impl Fn() + Send + 'static) -> Decoder {
        let slot = Arc::new(Slot::default());
        let (tx, rx) = mpsc::channel();
        let worker = slot.clone();
        let grid_seen = Arc::new(Mutex::new(None));
        let grid_seen_w = grid_seen.clone();
        let thread = std::thread::Builder::new()
            .name("qr-decoder".into())
            .spawn(move || {
                let mut last_logged: Option<String> = None;
                loop {
                    let frame = {
                        let mut st = worker.state.lock().unwrap();
                        loop {
                            if st.1 {
                                return;
                            }
                            if let Some(f) = st.0.take() {
                                break f;
                            }
                            st = worker.cv.wait(st).unwrap();
                        }
                    };
                    let started = std::time::Instant::now();
                    let (found, grid) = decode_frame(&frame);
                    if grid {
                        *grid_seen_w.lock().unwrap() = Some(std::time::Instant::now());
                    }
                    if let Some(found) = found {
                        let text = &found.text;
                        // The same code stays in view for many frames; log only changes.
                        if last_logged.as_deref() != Some(text.as_str()) {
                            log::info!(
                                "QR_LATENCY total={} ms (capture->decoded) decode={} ms frame={}x{} len={}",
                                frame.captured.elapsed().as_millis(),
                                started.elapsed().as_millis(),
                                frame.width,
                                frame.height,
                                text.len()
                            );
                            last_logged = Some(text.clone());
                        }
                        if tx.send(found).is_err() {
                            return;
                        }
                        wake();
                    }
                }
            })
            .expect("spawn decoder thread");
        Decoder { submitter: Submitter(slot), rx, grid_seen, thread: Some(thread) }
    }

    pub fn submitter(&self) -> Submitter {
        self.submitter.clone()
    }

    /// How long ago a QR-shaped grid was last in view (`None`: never).
    pub fn grid_age(&self) -> Option<std::time::Duration> {
        self.grid_seen.lock().unwrap().map(|t| t.elapsed())
    }

    /// Latest detection since the last call (older ones are dropped).
    pub fn poll(&self) -> Option<Detection> {
        self.rx.try_iter().last()
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        self.submitter.0.state.lock().unwrap().1 = true;
        self.submitter.0.cv.notify_one();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// Renders `text` as a QR code on a white canvas (scale px/module, 4-module quiet zone).
    fn render(text: &str, scale: usize) -> Frame {
        let code = qrcode::QrCode::new(text.as_bytes()).unwrap();
        let n = code.width();
        let side = (n + 8) * scale;
        let mut gray = vec![255u8; side * side];
        for (i, c) in code.to_colors().into_iter().enumerate() {
            if c == qrcode::Color::Dark {
                let (mx, my) = (i % n, i / n);
                for y in 0..scale {
                    for x in 0..scale {
                        gray[((my + 4) * scale + y) * side + (mx + 4) * scale + x] = 0;
                    }
                }
            }
        }
        Frame { width: side, height: side, gray, seq: 1, captured: Instant::now() }
    }

    #[test]
    fn decodes_url_and_unicode() {
        for text in ["https://example.com/a?b=1", "안녕하세요 QR 😀"] {
            assert_eq!(decode(&render(text, 5)).map(|d| d.text).as_deref(), Some(text));
        }
    }

    /// Rough latency probe: `cargo test -p qr-scanner --lib [--release] -- --ignored --nocapture`.
    /// Compares opt-level 0 (debug APK) with an optimized build on a 1280x720 frame.
    #[test]
    #[ignore = "timing probe, run manually"]
    fn timing_720p() {
        let qr = render("https://example.com/timing-probe", 12);
        let (w, h) = (1280usize, 720usize);
        // Gradient background (more realistic than flat white) with the QR in the middle.
        let mut with_code = Frame { width: w, height: h, gray: vec![0; w * h], seq: 1, captured: Instant::now() };
        for y in 0..h {
            for x in 0..w {
                with_code.gray[y * w + x] = (90 + (x * 80 / w) + (y * 40 / h)) as u8;
            }
        }
        let (ox, oy) = ((w - qr.width) / 2, (h.saturating_sub(qr.height)) / 2);
        for y in 0..qr.height.min(h) {
            for x in 0..qr.width.min(w) {
                with_code.gray[(oy + y) * w + ox + x] = qr.gray[y * qr.width + x];
            }
        }
        let mut no_code = Frame { width: w, height: h, gray: with_code.gray.clone(), seq: 2, captured: Instant::now() };
        // pseudo-random noise, no code
        let mut s = 12345u32;
        for p in no_code.gray.iter_mut() {
            s = s.wrapping_mul(1664525).wrapping_add(1013904223);
            *p = (*p).wrapping_add((s >> 28) as u8);
        }
        for (name, f) in [("with QR", &with_code), ("no QR (noise)", &no_code)] {
            let t = Instant::now();
            let r = decode(f);
            println!("{name}: {:?} -> {:?}", t.elapsed(), r.is_some());
        }
        assert!(decode(&with_code).is_some());
    }

    #[test]
    fn reports_corners_inside_the_quiet_zone() {
        let d = decode(&render("corners", 6)).unwrap();
        for [x, y] in d.corners {
            // 4-module quiet zone around the code: corners are well inside the frame.
            assert!((0.1..0.9).contains(&x) && (0.1..0.9).contains(&y), "{:?}", d.corners);
        }
    }

    #[test]
    fn decode_frame_reports_a_grid_even_when_it_cannot_decode() {
        let readable = render("grid presence", 6);
        let (found, seen) = decode_frame(&readable);
        assert!(found.is_some() && seen);

        // Blank: no grid. Blurring a real code keeps its finder patterns at first, but the
        // exact outcome depends on rqrr, so only the blank case is asserted strictly.
        let blank = Frame { width: 100, height: 100, gray: vec![200; 10_000], seq: 1, captured: Instant::now() };
        assert_eq!(decode_frame(&blank), (None, false));
    }

    #[test]
    fn blank_frame_gives_none() {
        let f = Frame { width: 100, height: 100, gray: vec![200; 10_000], seq: 1, captured: Instant::now() };
        assert_eq!(decode(&f), None);
    }

    #[test]
    fn short_buffer_is_rejected() {
        let f = Frame { width: 100, height: 100, gray: vec![0; 10], seq: 1, captured: Instant::now() };
        assert_eq!(decode(&f), None);
    }

    #[test]
    fn background_thread_delivers_result_and_stops() {
        let dec = Decoder::start(|| {});
        dec.submitter().submit(Arc::new(render("hello-thread", 4)));
        let t0 = Instant::now();
        let got = loop {
            if let Some(s) = dec.poll() {
                break s.text;
            }
            assert!(t0.elapsed() < Duration::from_secs(20), "timeout");
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(got, "hello-thread");
        drop(dec); // joins the thread; must not hang
    }
}
