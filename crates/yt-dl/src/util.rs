//! 순수 함수/상수: URL 검사, 시간·용량 포맷, 오류 분류, 재시도 전략.

pub const APP_TITLE: &str = "YouTube Downloader";
pub const APP_VERSION: &str = "5.2";
pub const DEFAULT_FFMPEG_DIR: &str = r"C:\Program Files (x86)\FFmpeg\bin";

/// 브라우저와 유사한 UA (기본 UA 가 차단되는 경우 대비).
pub const DEFAULT_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) \
AppleWebKit/537.36 (KHTML, like Gecko) Chrome/128.0.0.0 Safari/537.36";

/// player_client 재시도 순서 (None = yt-dlp 기본값).
pub const PLAYER_CLIENT_STRATEGIES: [Option<&str>; 4] =
    [None, Some("android,web"), Some("tv,web_safari"), Some("web_safari,mweb,web_creator,tv")];

pub const MP3_QUALITIES: [(&str, &str); 5] = [
    ("최고 품질", "320"),
    ("고품질", "256"),
    ("표준 품질", "192"),
    ("일반 품질", "128"),
    ("저용량", "96"),
];
pub const VIDEO_QUALITIES: [(&str, &str); 4] =
    [("4K", "2160"), ("1440P", "1440"), ("1080P", "1080"), ("720P", "720")];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Mp3,
    Video,
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Mode::Mp3 => "MP3",
            Mode::Video => "동영상",
        }
    }
}

/// 한 번의 시도 방식: (표시 이름, 브라우저 쿠키, player_client)
#[derive(Clone, Debug, PartialEq)]
pub struct Strategy {
    pub name: &'static str,
    pub browser: Option<&'static str>,
    pub player_client: Option<&'static str>,
}

/// 기본 → android → tv → (쿠키) Chrome → Edge. 쿠키 단계는 `auto_cookie` 일 때만.
pub fn download_strategies(auto_cookie: bool) -> Vec<Strategy> {
    let mut v = vec![
        Strategy { name: "기본 다운로드", browser: None, player_client: PLAYER_CLIENT_STRATEGIES[0] },
        Strategy { name: "android 클라이언트 재시도", browser: None, player_client: PLAYER_CLIENT_STRATEGIES[1] },
        Strategy { name: "tv 클라이언트 재시도", browser: None, player_client: PLAYER_CLIENT_STRATEGIES[2] },
    ];
    if auto_cookie {
        v.push(Strategy { name: "Chrome 쿠키 재시도", browser: Some("chrome"), player_client: PLAYER_CLIENT_STRATEGIES[3] });
        v.push(Strategy { name: "Edge 쿠키 재시도", browser: Some("edge"), player_client: PLAYER_CLIENT_STRATEGIES[3] });
    }
    v
}

pub fn valid_youtube_url(url: &str) -> bool {
    let l = url.trim().to_ascii_lowercase();
    ["http://", "https://"].iter().any(|p| {
        l.strip_prefix(p).is_some_and(|rest| {
            rest.starts_with("youtube.com/")
                || rest.starts_with("www.youtube.com/")
                || rest.starts_with("youtu.be/")
                || rest.starts_with("youtube-nocookie.com/")
                || rest.starts_with("www.youtube-nocookie.com/")
        })
    })
}

pub fn format_duration(seconds: Option<f64>) -> String {
    let Some(s) = seconds else { return "--:--".into() };
    let s = s as i64;
    let (h, rem) = (s / 3600, s % 3600);
    let (m, s) = (rem / 60, rem % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m:02}:{s:02}") }
}

pub fn format_bytes(value: f64) -> String {
    let mut v = value;
    for unit in ["B", "KB", "MB", "GB"] {
        if v < 1024.0 {
            return format!("{v:.1}{unit}");
        }
        v /= 1024.0;
    }
    format!("{v:.1}TB")
}

/// 다른 접근 방식(client/쿠키)으로 재시도할 가치가 있는 오류인지.
pub fn should_retry(text: &str) -> bool {
    let lower = text.to_lowercase();
    const KEYWORDS: [&str; 22] = [
        "403", "forbidden", "sign in", "login", "confirm you're not a bot", "not a bot",
        "age-restricted", "age restricted", "authentication", "cookies", "captcha", "bot",
        "sabr", "requested format is not available", "unable to download video data",
        "only images are available", "nsig extraction failed", "unable to extract",
        "fragment not found", "giving up after", "urlopen error", "incomplete read",
    ];
    KEYWORDS.iter().any(|k| lower.contains(k))
}

/// yt-dlp 로그를 GUI/CLI 에 보여줄 한 줄 메시지로 바꾼다.
pub fn friendly_error(text: &str) -> String {
    let text = text.trim();
    let lower = text.to_lowercase();
    let has = |k: &str| lower.contains(k);

    if has("403") || has("forbidden") {
        return "403 오류 - 브라우저 쿠키 재시도가 필요합니다.".into();
    }
    if has("sign in") || has("login") || has("authentication") {
        return "로그인이 필요합니다 - Chrome/Edge 쿠키를 사용하세요.".into();
    }
    if has("age-restricted") || has("age restricted") {
        return "연령 제한 영상 - 로그인된 브라우저 쿠키가 필요할 수 있습니다.".into();
    }
    if has("javascript") || has("js challenge") {
        return "YouTube JavaScript 처리 오류 - yt-dlp 와 Deno 를 업데이트하세요.".into();
    }
    if has("requested format is not available") {
        return "선택한 화질의 영상 형식을 사용할 수 없습니다. 더 낮은 화질을 선택해 보세요.".into();
    }
    if has("ffmpeg") {
        return "FFmpeg 오류 - FFmpeg 경로를 확인하세요.".into();
    }
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.is_empty() {
        return "알 수 없는 오류".into();
    }
    if one_line.chars().count() > 220 {
        let cut: String = one_line.chars().take(217).collect();
        return format!("{cut}...");
    }
    one_line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_validation() {
        assert!(valid_youtube_url("https://www.youtube.com/watch?v=abc"));
        assert!(valid_youtube_url("HTTP://YOUTU.BE/abc"));
        assert!(valid_youtube_url("https://youtube-nocookie.com/embed/x"));
        assert!(!valid_youtube_url("https://example.com/youtube.com/"));
        assert!(!valid_youtube_url("youtube.com/watch"));
        assert!(!valid_youtube_url("https://notyoutube.com/"));
    }

    #[test]
    fn durations_and_bytes() {
        assert_eq!(format_duration(None), "--:--");
        assert_eq!(format_duration(Some(65.0)), "01:05");
        assert_eq!(format_duration(Some(3725.4)), "1:02:05");
        assert_eq!(format_bytes(512.0), "512.0B");
        assert_eq!(format_bytes(1536.0), "1.5KB");
        assert_eq!(format_bytes(5.0 * 1024.0 * 1024.0), "5.0MB");
    }

    #[test]
    fn retry_and_errors() {
        assert!(should_retry("HTTP Error 403: Forbidden"));
        assert!(should_retry("Sign in to confirm you're not a bot"));
        assert!(!should_retry("disk full"));
        assert!(friendly_error("HTTP Error 403").contains("403"));
        assert_eq!(friendly_error("  "), "알 수 없는 오류");
        assert!(friendly_error(&"x ".repeat(300)).ends_with("..."));
    }

    #[test]
    fn strategies() {
        assert_eq!(download_strategies(false).len(), 3);
        let s = download_strategies(true);
        assert_eq!(s.len(), 5);
        assert_eq!(s[3].browser, Some("chrome"));
        assert_eq!(s[4].browser, Some("edge"));
    }
}