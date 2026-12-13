//! SRT 파싱/저장 (srt.py 포팅).

use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

static TIME_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(\d{1,2}:\d{2}:\d{2}[,.]\d{1,3})\s*-->\s*(\d{1,2}:\d{2}:\d{2}[,.]\d{1,3})(.*)")
        .unwrap()
});
static BLOCK_SPLIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n\s*\n").unwrap());
static LANG_SUFFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\.(en|eng|english|ja|jp|jpn|japanese)$").unwrap());

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub index: i64,
    pub start: String,
    pub end: String,
    pub text: String,
    /// 타임라인 뒤 좌표 등 (X1:... 등)
    pub extra: String,
}

pub fn parse_srt(content: &str) -> Vec<Entry> {
    let content = content
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let mut entries: Vec<Entry> = Vec::new();
    for block in BLOCK_SPLIT.split(content.trim()) {
        let lines: Vec<&str> = block.split('\n').collect();
        // 타임라인 줄 위치 탐색 (번호 줄이 없거나 깨진 경우 대비)
        let found = lines
            .iter()
            .take(3)
            .enumerate()
            .find_map(|(i, line)| TIME_RE.captures(line).map(|m| (i, m)));
        let Some((i, m)) = found else { continue };
        let text = lines[i + 1..].join("\n");
        let text = text.trim_matches('\n').to_string();
        entries.push(Entry {
            index: entries.len() as i64 + 1,
            start: m[1].to_string(),
            end: m[2].to_string(),
            text,
            extra: m[3].trim_end().to_string(),
        });
    }
    entries
}

pub fn format_srt(entries: &[Entry]) -> String {
    entries
        .iter()
        .enumerate()
        .map(|(n, e)| {
            format!(
                "{}\n{} --> {}{}\n{}\n",
                n + 1,
                e.start.replace('.', ","),
                e.end.replace('.', ","),
                e.extra,
                e.text
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn decode_strict(enc: &'static encoding_rs::Encoding, raw: &[u8]) -> Option<String> {
    enc.decode_without_bom_handling_and_without_replacement(raw)
        .map(|c| c.into_owned())
}

/// 인코딩을 순서대로 시도해 읽는다: utf-8(BOM 허용) → utf-16(BOM 있을 때만) → cp949 → shift_jis → cp1252 → latin-1.
pub fn decode_text(raw: &[u8]) -> String {
    let body = raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(raw);
    if let Ok(s) = std::str::from_utf8(body) {
        return s.to_string();
    }
    // utf-16 은 BOM 이 있을 때만 시도 (BOM 없는 영어 ANSI 파일이 utf-16 으로 깨져 읽히는 것 방지)
    let utf16 = if raw.starts_with(b"\xff\xfe") {
        Some(encoding_rs::UTF_16LE)
    } else if raw.starts_with(b"\xfe\xff") {
        Some(encoding_rs::UTF_16BE)
    } else {
        None
    };
    if let Some(enc) = utf16 {
        if let Some(s) = decode_strict(enc, &raw[2..]) {
            return s;
        }
    }
    for enc in [encoding_rs::EUC_KR, encoding_rs::SHIFT_JIS] {
        if let Some(s) = decode_strict(enc, raw) {
            return s;
        }
    }
    // cp1252: 정의되지 않은 바이트가 있으면 실패 (Python 과 동일)
    if !raw.iter().any(|b| matches!(b, 0x81 | 0x8d | 0x8f | 0x90 | 0x9d)) {
        if let Some(s) = decode_strict(encoding_rs::WINDOWS_1252, raw) {
            return s;
        }
    }
    raw.iter().map(|&b| b as char).collect() // latin-1
}

pub fn read_text(path: &Path) -> std::io::Result<String> {
    Ok(decode_text(&std::fs::read(path)?))
}

/// movie.en.srt -> movie.ko.srt
pub fn default_output(src: &Path) -> PathBuf {
    let stem = src
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let stem = LANG_SUFFIX.replace(&stem, "");
    src.with_file_name(format!("{stem}.ko.srt"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_format_roundtrip() {
        let src = "\u{feff}1\r\n00:00:01,000 --> 00:00:02,500 X1:10\r\nHello\r\nworld\r\n\r\n2\r\n00:00:03.000 --> 00:00:04.000\r\nBye\r\n";
        let e = parse_srt(src);
        assert_eq!(e.len(), 2);
        assert_eq!(e[0].text, "Hello\nworld");
        assert_eq!(e[0].extra, " X1:10");
        assert_eq!(e[1].start, "00:00:03.000");
        assert_eq!(
            format_srt(&e),
            "1\n00:00:01,000 --> 00:00:02,500 X1:10\nHello\nworld\n\n2\n00:00:03,000 --> 00:00:04,000\nBye\n"
        );
    }

    #[test]
    fn block_without_number_line() {
        let e = parse_srt("00:00:01,000 --> 00:00:02,000\nHi\n");
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].index, 1);
    }

    #[test]
    fn decoding_fallbacks() {
        assert_eq!(decode_text("안녕".as_bytes()), "안녕");
        let (cp949, _, _) = encoding_rs::EUC_KR.encode("안녕");
        assert_eq!(decode_text(&cp949), "안녕");
        let mut u16le = vec![0xff, 0xfe];
        for u in "hi".encode_utf16() {
            u16le.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(decode_text(&u16le), "hi");
    }

    #[test]
    fn default_output_names() {
        assert_eq!(
            default_output(Path::new("a/movie.EN.srt")),
            PathBuf::from("a/movie.ko.srt")
        );
        assert_eq!(default_output(Path::new("x.srt")), PathBuf::from("x.ko.srt"));
        assert_eq!(default_output(Path::new("相棒 EP02.srt")), PathBuf::from("相棒 EP02.ko.srt"));
    }
}
