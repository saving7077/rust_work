//! WEBP → PNG/JPEG 변환 로직 (GUI 없음).

use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{DynamicImage, RgbImage};
use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};

/// 변환 형식과 확장자 (콤보박스 순서 그대로).
pub const FORMATS: [(&str, &str); 3] = [("JPEG", ".jpg"), ("PNG", ".png"), ("JPEG XL", ".jxl")];

/// JPEG XL 품질(1~100) → butteraugli 거리. libjxl(cjxl -q) 과 같은 변환이며 100 은 무손실이다.
pub fn jxl_distance(quality: u8) -> Option<f32> {
    let q = quality.clamp(1, 100) as f32;
    if q >= 100.0 {
        None // 무손실
    } else if q >= 30.0 {
        Some(0.1 + (100.0 - q) * 0.09)
    } else {
        Some(6.24 + 2.5f32.powf((30.0 - q) / 5.0) / 6.25)
    }
}

fn encode_jxl(img: &DynamicImage, quality: u8) -> Result<Vec<u8>, String> {
    use jxl_encoder::{LosslessConfig, LossyConfig, PixelLayout};
    let (w, h) = (img.width(), img.height());
    let (pixels, layout) = if img.color().has_alpha() {
        (img.to_rgba8().into_raw(), PixelLayout::Rgba8)
    } else {
        (img.to_rgb8().into_raw(), PixelLayout::Rgb8)
    };
    match jxl_distance(quality) {
        None => LosslessConfig::new().with_effort(2).encode(&pixels, w, h, layout),
        Some(d) => LossyConfig::new(d).with_effort(5).encode(&pixels, w, h, layout),
    }
    .map_err(|e| e.to_string())
}

pub fn extension(fmt: &str) -> &'static str {
    FORMATS.iter().find(|(n, _)| *n == fmt).map_or(".png", |(_, e)| e)
}

/// 폴더 안(하위 폴더 제외)의 .webp 파일 목록 (정렬됨).
pub fn collect_webp(folder: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut v: Vec<PathBuf> = fs::read_dir(folder)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.is_file()
                && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("webp"))
        })
        .collect();
    v.sort();
    Ok(v)
}

/// 이미 있으면 'name (1).ext' 식으로 덮어쓰기를 피한다.
pub fn unique_path(path: PathBuf) -> PathBuf {
    if !path.exists() {
        return path;
    }
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = path.extension().map(|s| format!(".{}", s.to_string_lossy())).unwrap_or_default();
    let mut n = 1;
    loop {
        let cand = path.with_file_name(format!("{stem} ({n}){ext}"));
        if !cand.exists() {
            return cand;
        }
        n += 1;
    }
}

/// 투명 영역을 흰 배경에 합성해 RGB 로 만든다 (JPEG 은 알파가 없음).
fn flatten_on_white(img: &DynamicImage) -> RgbImage {
    if !img.color().has_alpha() {
        return img.to_rgb8();
    }
    let rgba = img.to_rgba8();
    let mut buf = Vec::with_capacity(rgba.width() as usize * rgba.height() as usize * 3);
    for p in rgba.as_raw().chunks_exact(4) {
        let a = p[3] as u32;
        for &c in &p[..3] {
            buf.push(((c as u32 * a + 255 * (255 - a) + 127) / 255) as u8);
        }
    }
    RgbImage::from_raw(rgba.width(), rgba.height(), buf).expect("버퍼 크기가 맞음")
}

/// 아직 없는 이름으로 파일을 만든다 (`name (1).ext` …). `create_new` 로 확보하므로
/// 여러 스레드가 같은 이름을 동시에 노려도 서로 덮어쓰지 않는다.
fn create_unique(path: &Path) -> std::io::Result<(PathBuf, File)> {
    use std::io::ErrorKind;
    let open = |p: &Path| fs::OpenOptions::new().write(true).create_new(true).open(p);
    match open(path) {
        Ok(f) => return Ok((path.to_path_buf(), f)),
        Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(e),
        Err(_) => {}
    }
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = path.extension().map(|s| format!(".{}", s.to_string_lossy())).unwrap_or_default();
    for n in 1.. {
        let cand = path.with_file_name(format!("{stem} ({n}){ext}"));
        match open(&cand) {
            Ok(f) => return Ok((cand, f)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

/// 한 파일을 변환하고 출력 경로를 돌려준다. 애니메이션 WEBP 는 첫 프레임만 쓴다.
/// 여러 스레드에서 동시에 불러도 안전하다.
pub fn convert_one(src: &Path, out_dir: &Path, fmt: &str, quality: u8) -> Result<PathBuf, String> {
    fs::create_dir_all(out_dir).map_err(|e| e.to_string())?;
    let stem = src.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let img = image::open(src).map_err(|e| e.to_string())?;
    let (out, file) =
        create_unique(&out_dir.join(format!("{stem}{}", extension(fmt)))).map_err(|e| e.to_string())?;

    let result = (|| -> Result<(), String> {
        if fmt == "JPEG XL" {
            use std::io::Write;
            let data = encode_jxl(&img, quality)?;
            return BufWriter::new(file).write_all(&data).map_err(|e| e.to_string());
        }
        let w = BufWriter::new(file);
        if fmt == "JPEG" {
            let rgb = flatten_on_white(&img);
            let (jw, jh) = (u16::try_from(rgb.width()), u16::try_from(rgb.height()));
            let (Ok(jw), Ok(jh)) = (jw, jh) else {
                return Err("JPEG 은 가로/세로 65535 픽셀까지만 지원합니다.".into());
            };
            let mut enc = jpeg_encoder::Encoder::new(w, quality.clamp(1, 100));
            enc.set_optimized_huffman_tables(false); // 켜면 파일이 몇 % 작아지지만 인코딩이 3배 이상 느려진다
            enc.encode(rgb.as_raw(), jw, jh, jpeg_encoder::ColorType::Rgb).map_err(|e| e.to_string())
        } else {
            // Best 는 매우 느리다. Fast + Adaptive 필터가 속도/크기 균형이 가장 좋다.
            let enc = PngEncoder::new_with_quality(w, CompressionType::Fast, FilterType::Adaptive);
            img.write_with_encoder(enc).map_err(|e| e.to_string())
        }
    })();
    match result {
        Ok(()) => Ok(out),
        Err(e) => {
            let _ = fs::remove_file(&out); // 반쪽짜리 파일을 남기지 않는다
            Err(e)
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("webp_conv_test_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn unique_path_avoids_overwrite() {
        let d = tmp("unique");
        let p = d.join("a.png");
        assert_eq!(unique_path(p.clone()), p);
        fs::write(&p, b"x").unwrap();
        assert_eq!(unique_path(p.clone()), d.join("a (1).png"));
        fs::write(d.join("a (1).png"), b"x").unwrap();
        assert_eq!(unique_path(p), d.join("a (2).png"));
    }

    #[test]
    fn collect_only_webp_case_insensitive() {
        let d = tmp("collect");
        for n in ["b.webp", "a.WEBP", "c.png"] {
            fs::write(d.join(n), b"x").unwrap();
        }
        fs::create_dir(d.join("sub.webp")).unwrap();
        let names: Vec<_> = collect_webp(&d)
            .unwrap()
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["a.WEBP", "b.webp"]);
    }

    #[test]
    fn flatten_blends_alpha_on_white() {
        let mut im = image::RgbaImage::new(2, 1);
        im.put_pixel(0, 0, image::Rgba([0, 0, 0, 0]));
        im.put_pixel(1, 0, image::Rgba([10, 20, 30, 255]));
        let out = flatten_on_white(&DynamicImage::ImageRgba8(im));
        assert_eq!(out.get_pixel(0, 0).0, [255, 255, 255]);
        assert_eq!(out.get_pixel(1, 0).0, [10, 20, 30]);
    }

    #[test]
    fn converts_webp_to_png_and_jpeg() {
        let d = tmp("roundtrip");
        let src = d.join("pic.webp");
        let mut im = image::RgbaImage::new(8, 8);
        for p in im.pixels_mut() {
            *p = image::Rgba([200, 30, 30, 255]);
        }
        im.save(&src).unwrap(); // 확장자로 WEBP(무손실) 인코딩
        let out = d.join("out");
        let png = convert_one(&src, &out, "PNG", 100).unwrap();
        assert_eq!(png, out.join("pic.png"));
        assert_eq!(image::open(&png).unwrap().to_rgba8().get_pixel(0, 0).0, [200, 30, 30, 255]);
        let jpg = convert_one(&src, &out, "JPEG", 90).unwrap();
        assert_eq!(jpg, out.join("pic.jpg"));
        let px = image::open(&jpg).unwrap().to_rgb8().get_pixel(0, 0).0;
        assert!(px[0] > 180 && px[1] < 60);
        // JPEG XL: 무손실(100)과 손실(80) 모두 JXL 시그니처(코드스트림 FF 0A 또는 컨테이너)로 시작
        for q in [100, 80] {
            let jxl = convert_one(&src, &out, "JPEG XL", q).unwrap();
            assert_eq!(jxl.extension().unwrap(), "jxl");
            let b = fs::read(&jxl).unwrap();
            assert!(b.starts_with(&[0xFF, 0x0A]) || b.starts_with(b"\0\0\0\x0cJXL "));
        }
        assert!((jxl_distance(90).unwrap() - 1.0).abs() < 1e-5 && jxl_distance(100).is_none());
        // 같은 이름이 있으면 (1) 이 붙는다
        assert_eq!(convert_one(&src, &out, "PNG", 100).unwrap(), out.join("pic (1).png"));
    }

    #[test]
    fn bad_file_fails_without_leftover() {
        let d = tmp("bad");
        let src = d.join("bad.webp");
        fs::write(&src, b"not a webp").unwrap();
        let out = d.join("out");
        assert!(convert_one(&src, &out, "PNG", 95).is_err());
        assert!(!out.join("bad.png").exists());
    }
}
