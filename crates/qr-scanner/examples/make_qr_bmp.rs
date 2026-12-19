//! Writes a QR code as a plain 24-bit BMP (opens in any Windows viewer) for on-screen testing.
//!
//! ```text
//! cargo run -p qr-scanner --example make_qr_bmp -- "https://example.com/qr-test" out.bmp [pixels-per-module]
//! ```

use std::{env, fs, process::ExitCode};

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    let (Some(text), Some(out)) = (args.get(1), args.get(2)) else {
        eprintln!("usage: make_qr_bmp <text> <out.bmp> [pixels-per-module]");
        return ExitCode::FAILURE;
    };
    let scale: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(16);

    let code = match qrcode::QrCode::new(text.as_bytes()) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("cannot encode: {e}");
            return ExitCode::FAILURE;
        }
    };
    let n = code.width();
    let side = (n + 8) * scale; // 4-module quiet zone on every side
    let colors = code.to_colors();

    // 24-bit BMP: rows are bottom-up and padded to a multiple of 4 bytes.
    let row_bytes = (side * 3).div_ceil(4) * 4;
    let image_size = row_bytes * side;
    let mut bmp = Vec::with_capacity(54 + image_size);
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&((54 + image_size) as u32).to_le_bytes());
    bmp.extend_from_slice(&[0; 4]);
    bmp.extend_from_slice(&54u32.to_le_bytes());
    bmp.extend_from_slice(&40u32.to_le_bytes());
    bmp.extend_from_slice(&(side as i32).to_le_bytes());
    bmp.extend_from_slice(&(side as i32).to_le_bytes());
    bmp.extend_from_slice(&1u16.to_le_bytes());
    bmp.extend_from_slice(&24u16.to_le_bytes());
    bmp.extend_from_slice(&[0; 4]); // BI_RGB
    bmp.extend_from_slice(&(image_size as u32).to_le_bytes());
    bmp.extend_from_slice(&[0; 16]);
    for y in (0..side).rev() {
        let mut row = vec![255u8; row_bytes];
        for x in 0..side {
            let (mx, my) = (x / scale, y / scale);
            let dark = (4..n + 4).contains(&mx)
                && (4..n + 4).contains(&my)
                && colors[(my - 4) * n + (mx - 4)] == qrcode::Color::Dark;
            if dark {
                row[x * 3..x * 3 + 3].fill(0);
            }
        }
        bmp.extend_from_slice(&row);
    }
    if let Err(e) = fs::write(out, bmp) {
        eprintln!("cannot write {out}: {e}");
        return ExitCode::FAILURE;
    }
    println!("{n}x{n} modules, {side}x{side} px -> {out}");
    ExitCode::SUCCESS
}
