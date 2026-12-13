//! 번역에 쓸 수 있는 Gemini 모델 목록 (낮은 버전 → 최신 순).

use regex::Regex;
use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::sync::LazyLock;

/// 오프라인/조회 실패 시 목록 (낮은 버전 → 높은 버전)
pub const FALLBACK: &[&str] = &[
    "gemini-2.0-flash-lite",
    "gemini-2.0-flash",
    "gemini-2.5-flash-lite",
    "gemini-2.5-flash",
    "gemini-2.5-pro",
    "gemini-3-flash-preview",
    "gemini-3.1-flash-lite",
    "gemini-3.1-pro-preview",
    "gemini-3.5-flash-lite",
    "gemini-3.5-flash",
    "gemini-flash-lite-latest",
    "gemini-flash-latest",
    "gemini-pro-latest",
];

/// 자막 번역과 무관한 모델 (음성/이미지/로봇/도구 전용 등)
const EXCLUDE: &[&str] = &[
    "tts", "image", "transcribe", "robotics", "computer-use", "customtools", "embedding",
    "banana", "omni", "live", "audio", "aqa", "imagen", "veo", "learnlm",
];

static VERSION_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^gemini-(\d+(?:\.\d+)?)").unwrap());

/// (별칭 여부, 버전, 등급, 이름): 'latest' 별칭은 맨 뒤, 나머지는 버전 오름차순.
fn sort_key(name: &str) -> (bool, f64, u8, &str) {
    let version = VERSION_RE
        .captures(name)
        .and_then(|m| m[1].parse::<f64>().ok())
        .unwrap_or(0.0);
    let tier = if name.contains("pro") {
        2
    } else if name.contains("lite") {
        0
    } else {
        1
    };
    (name.contains("latest"), version, tier, name)
}

pub fn is_translation_model(name: &str) -> bool {
    let name = name.to_lowercase();
    name.starts_with("gemini") && !EXCLUDE.iter().any(|x| name.contains(x))
}

pub fn sort_models<S: AsRef<str>>(names: &[S]) -> Vec<String> {
    let bare: BTreeSet<&str> = names
        .iter()
        .map(|n| {
            let n = n.as_ref();
            n.strip_prefix("models/").unwrap_or(n)
        })
        .collect();
    let mut v: Vec<&str> = bare.into_iter().filter(|n| is_translation_model(n)).collect();
    v.sort_by(|a, b| {
        let (ka, kb) = (sort_key(a), sort_key(b));
        ka.0.cmp(&kb.0)
            .then(ka.1.partial_cmp(&kb.1).unwrap_or(Ordering::Equal))
            .then(ka.2.cmp(&kb.2))
            .then(ka.3.cmp(kb.3))
    });
    v.into_iter().map(String::from).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_and_sorts() {
        let got = sort_models(&[
            "models/gemini-2.5-pro",
            "models/gemini-flash-latest",
            "models/gemini-2.5-flash",
            "models/gemini-2.5-flash-preview-tts",
            "models/text-embedding-004",
            "models/gemini-2.5-flash-lite",
            "models/gemini-3.5-flash",
        ]);
        assert_eq!(
            got,
            [
                "gemini-2.5-flash-lite",
                "gemini-2.5-flash",
                "gemini-2.5-pro",
                "gemini-3.5-flash",
                "gemini-flash-latest"
            ]
        );
    }
}
