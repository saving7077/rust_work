//! Geometry and timing of the "code recognised" motion (platform independent, unit-tested).
//!
//! Timeline, measured from the moment a code is decoded:
//! * `0 .. FIT`        the four corner brackets glide from the big idle square onto the code,
//! * `FIT .. ACT_AT`   they rest exactly on the code (`HOLD`), so the match is visible,
//! * `ACT_AT`          the result is acted on (URL opens at once, text slides in `SLIDE` long).
//!
//! Rectangles are `[min_x, min_y, max_x, max_y]` in points.

pub type R = [f32; 4];

pub const FIT: f32 = 0.20;
pub const HOLD: f32 = 0.10;
pub const ACT_AT: f32 = FIT + HOLD;
pub const SLIDE: f32 = 0.25;
/// Brackets sit this much (fraction of the code size, each side) outside the code.
pub const CODE_PAD: f32 = 0.02;

pub fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

pub fn lerp_rect(a: R, b: R, t: f32) -> R {
    [lerp(a[0], b[0], t), lerp(a[1], b[1], t), lerp(a[2], b[2], t), lerp(a[3], b[3], t)]
}

/// Largest-fill ("cover") placement of a `w`x`h` image centred in `area`; overflow is cropped.
pub fn cover(w: f32, h: f32, area: R) -> R {
    let (aw, ah) = (area[2] - area[0], area[3] - area[1]);
    if w <= 0.0 || h <= 0.0 {
        return area;
    }
    let s = (aw / w).max(ah / h);
    let (iw, ih) = (w * s, h * s);
    let (x, y) = (area[0] + (aw - iw) / 2.0, area[1] + (ah - ih) / 2.0);
    [x, y, x + iw, y + ih]
}

/// Idle bracket square: `frac` of the area width, centred.
pub fn idle_square(area: R, frac: f32) -> R {
    let side = (area[2] - area[0]) * frac;
    let (cx, cy) = ((area[0] + area[2]) / 2.0, (area[1] + area[3]) / 2.0);
    [cx - side / 2.0, cy - side / 2.0, cx + side / 2.0, cy + side / 2.0]
}

/// Bounding box of the code's normalised corners placed on `image`, grown by `pad` (fraction of
/// its size) and never smaller than `min_side`.
pub fn code_rect(corners: [[f32; 2]; 4], image: R, pad: f32, min_side: f32) -> R {
    let (iw, ih) = (image[2] - image[0], image[3] - image[1]);
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for [x, y] in corners {
        let (px, py) = (image[0] + x * iw, image[1] + y * ih);
        x0 = x0.min(px);
        y0 = y0.min(py);
        x1 = x1.max(px);
        y1 = y1.max(py);
    }
    let (w, h) = ((x1 - x0).max(min_side), (y1 - y0).max(min_side));
    let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    let (hw, hh) = (w * (1.0 + 2.0 * pad) / 2.0, h * (1.0 + 2.0 * pad) / 2.0);
    [cx - hw, cy - hh, cx + hw, cy + hh]
}

/// Bracket rectangle and opacity `t` seconds after detection. The brackets stay fully visible
/// and exactly on the code from `FIT` until the result is acted on at `ACT_AT`.
pub fn brackets(idle: R, code: R, t: f32) -> (R, f32) {
    (lerp_rect(idle, code, ease_out_cubic(t / FIT)), 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cover_fills_area_and_keeps_aspect() {
        // 4:3 landscape image into a tall 1:2 area: height fits, width overflows.
        let r = cover(400.0, 300.0, [0.0, 0.0, 100.0, 200.0]);
        assert!((r[3] - r[1] - 200.0).abs() < 1e-3);
        assert!(r[0] < 0.0 && r[2] > 100.0);
        assert!(((r[2] - r[0]) / (r[3] - r[1]) - 4.0 / 3.0).abs() < 1e-3);
        assert_eq!(cover(0.0, 10.0, [1.0, 2.0, 3.0, 4.0]), [1.0, 2.0, 3.0, 4.0]);
    }

    #[test]
    fn brackets_start_idle_and_sit_exactly_on_the_code_before_the_action() {
        let idle = idle_square([0.0, 100.0, 400.0, 900.0], 0.62);
        let code = [150.0, 400.0, 250.0, 500.0];
        let (r0, a0) = brackets(idle, code, 0.0);
        assert_eq!((r0, a0), (idle, 1.0));
        // Matched at FIT, and still matched (and visible) at the moment the action fires.
        for t in [FIT, FIT + HOLD / 2.0, ACT_AT] {
            let (r, a) = brackets(idle, code, t);
            for i in 0..4 {
                assert!((r[i] - code[i]).abs() < 1e-3, "t={t} {r:?}");
            }
            assert_eq!(a, 1.0);
        }
        // Still travelling halfway through the glide.
        let (rm, _) = brackets(idle, code, FIT / 2.0);
        assert!((rm[0] - code[0]).abs() > 1.0);
    }

    #[test]
    fn code_rect_covers_corners_with_padding_and_minimum() {
        let image = [0.0, 0.0, 200.0, 100.0];
        let r = code_rect([[0.4, 0.4], [0.6, 0.4], [0.6, 0.6], [0.4, 0.6]], image, 0.1, 10.0);
        // code is 40x20 px; +10% each side -> 48x24, centred at (100, 50)
        assert!((r[0] - 76.0).abs() < 1e-3 && (r[2] - 124.0).abs() < 1e-3, "{r:?}");
        assert!((r[1] - 38.0).abs() < 1e-3 && (r[3] - 62.0).abs() < 1e-3, "{r:?}");
        let tiny = code_rect([[0.5, 0.5]; 4], image, 0.0, 30.0);
        assert!((tiny[2] - tiny[0] - 30.0).abs() < 1e-3);
    }

    #[test]
    fn easing_is_monotonic_and_clamped() {
        assert_eq!(ease_out_cubic(-1.0), 0.0);
        assert_eq!(ease_out_cubic(2.0), 1.0);
        assert!(ease_out_cubic(0.3) < ease_out_cubic(0.6));
    }
}
