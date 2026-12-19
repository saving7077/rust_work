//! JSON 설정 저장: ~/.gemini_srt/config.json (Google Cloud 프로젝트 ID 3개 포함).

use serde_json::{Value, json};
use std::path::PathBuf;

pub const KEY_SLOTS: usize = 3;
pub const DEFAULT_MODEL: &str = "gemini-3.8-flash";

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// Google Cloud 프로젝트 ID. 순서대로 #1 -> #2 -> #3 사용 (항상 KEY_SLOTS 개)
    pub api_keys: Vec<String>,
    pub model: String,
    pub batch: usize,
    pub context: usize,
    pub temperature: f64,
    pub outdir: String,
    pub description: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            api_keys: vec![String::new(); KEY_SLOTS],
            model: DEFAULT_MODEL.into(),
            batch: 100,
            context: 20,
            temperature: 0.3,
            outdir: String::new(),
            description: String::new(),
        }
    }
}

pub fn config_path() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".gemini_srt")
        .join("config.json")
}

impl Config {
    /// 필드별로 읽어 잘못된 값만 기본값으로 둔다. 파일이 없거나 깨져도 기본값을 돌려준다.
    pub fn from_json(v: &Value) -> Self {
        let mut c = Config::default();
        if let Some(a) = v.get("project_ids").and_then(Value::as_array) {
            c.api_keys = a
                .iter()
                .map(|k| match k {
                    Value::String(s) => s.trim().to_string(),
                    other => other.to_string(),
                })
                .collect();
        }
        c.api_keys.truncate(KEY_SLOTS);
        c.api_keys.resize(KEY_SLOTS, String::new());
        if let Some(s) = v.get("model").and_then(Value::as_str) {
            c.model = s.to_string();
        }
        if let Some(n) = v.get("batch").and_then(Value::as_u64) {
            c.batch = n as usize;
        }
        if let Some(n) = v.get("context").and_then(Value::as_u64) {
            c.context = n as usize;
        }
        if let Some(n) = v.get("temperature").and_then(Value::as_f64) {
            c.temperature = n;
        }
        if let Some(s) = v.get("outdir").and_then(Value::as_str) {
            c.outdir = s.to_string();
        }
        if let Some(s) = v.get("description").and_then(Value::as_str) {
            c.description = s.to_string();
        }
        c
    }

    pub fn to_json(&self) -> Value {
        json!({
            "project_ids": self.api_keys,
            "model": self.model,
            "batch": self.batch,
            "context": self.context,
            "temperature": self.temperature,
            "outdir": self.outdir,
            "description": self.description,
        })
    }
}

pub fn load() -> Config {
    std::fs::read_to_string(config_path())
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .map(|v| Config::from_json(&v))
        .unwrap_or_default()
}

pub fn save(cfg: &Config) -> std::io::Result<()> {
    let path = config_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text = serde_json::to_string_pretty(&cfg.to_json()).map_err(std::io::Error::other)?;
    std::fs::write(path, text)
}

/// 빈 칸/중복 제거, 순서 유지.
pub fn clean_keys<'a>(keys: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for k in keys {
        let k = k.trim().trim_matches('"').trim_matches('\'');
        if !k.is_empty() && !out.iter().any(|o| o == k) {
            out.push(k.to_string());
        }
    }
    out
}

/// 키 목록을 저장 슬롯 수(KEY_SLOTS)에 맞게 빈 칸으로 채운다.
pub fn pad_keys(mut keys: Vec<String>) -> Vec<String> {
    keys.truncate(KEY_SLOTS);
    keys.resize(KEY_SLOTS, String::new());
    keys
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_keys_dedups_and_unquotes() {
        assert_eq!(clean_keys(["  a ", "\"b\"", "a", "", "'c'"]), ["a", "b", "c"]);
    }

    #[test]
    fn pad_keys_fills_and_truncates() {
        assert_eq!(pad_keys(vec!["a".into()]), ["a", "", ""]);
        assert_eq!(pad_keys(vec![]), ["", "", ""]);
        let many: Vec<String> = ["a", "b", "c", "d"].iter().map(|s| s.to_string()).collect();
        assert_eq!(pad_keys(many), ["a", "b", "c"]);
    }

    #[test]
    fn config_json_roundtrip() {
        let cfg = Config {
            api_keys: pad_keys(vec!["k1".into(), "k2".into()]),
            model: "m".into(),
            batch: 50,
            context: 5,
            temperature: 0.7,
            outdir: "out".into(),
            description: "desc".into(),
        };
        assert_eq!(Config::from_json(&cfg.to_json()), cfg);
    }

    #[test]
    fn from_json_is_tolerant() {
        let v = json!({"project_ids": ["x"], "batch": "bad", "model": "m", "unknown": 1});
        let c = Config::from_json(&v);
        assert_eq!(c.api_keys, ["x", "", ""]);
        assert_eq!(c.batch, 100);
        assert_eq!(c.model, "m");
    }
}
