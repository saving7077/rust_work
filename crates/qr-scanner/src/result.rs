//! Classification of a scan result (platform independent).

/// Returns the trimmed text if it is a single http(s) URL that is safe to hand
/// to `ACTION_VIEW`. Other schemes (`file:`, `intent:`, `javascript:`, ...) are
/// deliberately not treated as openable.
pub fn as_http_url(text: &str) -> Option<&str> {
    let t = text.trim();
    let lower = t.get(..8).unwrap_or(t).to_ascii_lowercase();
    let rest = if lower.starts_with("https://") {
        &t[8..]
    } else if lower.starts_with("http://") {
        &t[7..]
    } else {
        return None;
    };
    // Needs a host, and no whitespace / control characters anywhere.
    let host_ok = rest.chars().next().is_some_and(|c| c.is_alphanumeric() || c == '[');
    if host_ok && !t.chars().any(|c| c.is_whitespace() || c.is_control()) {
        Some(t)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::as_http_url;

    #[test]
    fn accepts_http_and_https() {
        assert_eq!(as_http_url("https://example.com/a?b=1"), Some("https://example.com/a?b=1"));
        assert_eq!(as_http_url("HTTP://Example.com"), Some("HTTP://Example.com"));
        assert_eq!(as_http_url("  https://example.com \n"), Some("https://example.com"));
        assert_eq!(as_http_url("http://192.168.0.1:8080/x"), Some("http://192.168.0.1:8080/x"));
        assert_eq!(as_http_url("https://한글.kr/경로"), Some("https://한글.kr/경로"));
    }

    #[test]
    fn rejects_other_schemes_and_plain_text() {
        for s in [
            "",
            "hello world",
            "example.com",
            "ftp://example.com",
            "file:///sdcard/a",
            "javascript:alert(1)",
            "intent://scan/#Intent;scheme=zxing;end",
            "mailto:a@b.c",
            "tel:123",
            "https://",
            "https:// example.com",
            "https://exa mple.com",
            "http://a.com\nhttp://b.com",
        ] {
            assert_eq!(as_http_url(s), None, "{s:?}");
        }
    }
}
