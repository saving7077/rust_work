//! Gemini 로 영어/일본어 자막을 한국어로 번역한다 (translator.py 포팅).
//!
//!  - batch 단위 [{"index","text"}] JSON 전송 + response_schema 구조화 출력
//!  - 직전 batch 의 원문/번역을 컨텍스트로 전달
//!  - 응답 검증(개수/index/빈 번역/미번역), 실패 시 batch 축소 후 재시도
//!  - API 키 여러 개: 한도 초과(quota/429)나 키 오류가 나면 즉시 다음 키로 넘어가 같은 batch 를
//!    다시 번역한다. 모든 키가 연달아 실패하면 60초 대기 후 다시 순회한다.
//!  - 매 batch 후 부분 결과 + .progress 저장 -> 중단 후 이어서 번역

use crate::srt::{Entry, format_srt, parse_srt, read_text};
pub use crate::store::DEFAULT_MODEL;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

/// 모든 키가 실패한 뒤 60초 대기하며 다시 순회하는 최대 횟수
pub const MAX_KEY_ROUNDS: u32 = 3;

const SYSTEM_PROMPT: &str = r#"You are a professional subtitle translator. Translate subtitles into natural, fluent Korean (한국어).

Rules:
- The source language is English or Japanese; detect it automatically. EVERY line must be translated into Korean — never copy the English/Japanese original as the output (only proper nouns, brand names or sound-only text like "Mm-hmm" may stay as is). Translate sound cues such as [music] or (laughs) too.
- Input is a JSON array of {"index": int, "text": str}. Return a JSON array with exactly the same number of items and the same "index" values, each "text" translated.
- Keep line breaks (\n) where the original has them; do not merge or split entries.
- Keep HTML-like tags (<i>, <b>, <font ...>), {\an8}-style position codes and music symbols (♪) as they are.
- Translate for spoken, subtitle-length Korean; keep tone, register and speaker intent. For Japanese, resolve omitted subjects from context and render honorific levels naturally.
- Do not add explanations, notes, or romanization. Never leave a non-empty line empty.
- Use the previous context (if provided) only for consistency of names and terms; do not translate it again.
{description}"#;

#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum TranslateError {
    #[error("{0}")]
    Msg(String),
    #[error("취소됨")]
    Cancelled,
}

impl From<std::io::Error> for TranslateError {
    fn from(e: std::io::Error) -> Self {
        TranslateError::Msg(e.to_string())
    }
}

fn msg(s: impl Into<String>) -> TranslateError {
    TranslateError::Msg(s.into())
}

/// API 호출 실패 (HTTP 상태 코드 + 응답 본문/오류 문자열)
#[derive(Debug, Clone, thiserror::Error)]
#[error("{}", match .code { Some(c) => format!("{c} {}", .message), None => .message.clone() })]
pub struct ApiError {
    pub code: Option<u16>,
    pub message: String,
}

/// Gemini 호출 추상화 (테스트에서 mock 으로 교체)
pub trait Backend: Send {
    /// 응답 텍스트를 돌려준다. 비어 있으면 "" 를 돌려준다.
    fn generate(
        &self,
        key: &str,
        model: &str,
        system: &str,
        prompt: &str,
        temperature: f64,
    ) -> Result<String, ApiError>;
}

pub type LogFn = Arc<dyn Fn(&str) + Send + Sync>;

pub fn stdout_log() -> LogFn {
    Arc::new(|m| println!("{m}"))
}

// ------------------------------------------------------------------ 검증 보조
static HANGUL_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\x{AC00}-\x{D7A3}]").unwrap());
static WORD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[A-Za-z]{3,}|[\x{3040}-\x{30FF}\x{4E00}-\x{9FFF}]{2,}").unwrap()
});
static MARKUP_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]+>|\{[^}]*\}").unwrap());
static FENCE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^```(?:json)?\s*|\s*```$").unwrap());

/// 태그/기호를 제외하고 번역 대상 단어(영문 3자 이상 또는 일본어 2자 이상)가 있는지.
fn needs_translation(text: &str) -> bool {
    WORD_RE.is_match(&MARKUP_RE.replace_all(text, ""))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    Quota,
    BadKey,
    Server,
    Other,
}

/// 'quota'(한도 초과) | 'badkey'(키 오류) | 'server'(일시적 서버 오류) | 'other'.
pub fn classify_error(code: Option<u16>, message: &str) -> ErrorKind {
    let msg = message.to_lowercase();
    let has = |keys: &[&str]| keys.iter().any(|k| msg.contains(k));
    if code == Some(429) || has(&["resource_exhausted", "quota", "429", "rate limit"]) {
        return ErrorKind::Quota;
    }
    let auth_code = matches!(code, Some(400 | 401 | 403))
        && has(&["api key", "api_key", "permission", "unauthenticated"]);
    if auth_code || has(&["api_key_invalid", "api key not valid", "permission_denied", "unauthenticated"]) {
        return ErrorKind::BadKey;
    }
    if matches!(code, Some(500 | 503)) || has(&["500", "503", "unavailable", "overloaded"]) {
        return ErrorKind::Server;
    }
    ErrorKind::Other
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Item {
    index: i64,
    text: String,
}

enum ReqError {
    Api(ApiError),
    Invalid(TranslateError), // 응답 형식/내용 문제 (재시도 대상, 키 전환 대상 아님)
}

impl std::fmt::Display for ReqError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReqError::Api(e) => e.fmt(f),
            ReqError::Invalid(e) => e.fmt(f),
        }
    }
}

fn truncate(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// 응답 JSON 이 깨졌을 때 코드 펜스를 벗겨 다시 파싱한다.
fn repair(text: &str) -> Result<Value, TranslateError> {
    let stripped = FENCE_RE.replace_all(text.trim(), "");
    serde_json::from_str(&stripped).map_err(|e| msg(format!("JSON 파싱 실패: {e}")))
}

fn value_to_index(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn validate(batch: &[Item], data: Value) -> Result<Vec<Item>, TranslateError> {
    // {"translations": [...]} 형태 방어
    let data = match data {
        Value::Object(map) => map.into_iter().map(|(_, v)| v).find(|v| v.is_array()),
        other => Some(other),
    };
    let Some(Value::Array(arr)) = data else {
        return Err(msg("응답이 배열이 아님"));
    };
    if arr.len() != batch.len() {
        return Err(msg(format!("줄 수 불일치: 요청 {}, 응답 {}", batch.len(), arr.len())));
    }
    let mut by_index: HashMap<i64, String> = HashMap::new();
    for item in &arr {
        let (Some(idx), Some(text)) = (item.get("index"), item.get("text")) else {
            return Err(msg("index/text 누락"));
        };
        let idx = value_to_index(idx).ok_or_else(|| msg("index/text 누락"))?;
        let text = match text {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        by_index.insert(idx, text);
    }
    for src in batch {
        let Some(got) = by_index.get(&src.index) else {
            return Err(msg(format!("index {} 누락", src.index)));
        };
        if !src.text.trim().is_empty() && got.trim().is_empty() {
            return Err(msg(format!("index {} 번역이 비어 있음", src.index)));
        }
    }
    // 모델이 번역하지 않고 원문을 그대로 돌려주는 경우 감지
    let need: Vec<&Item> = batch.iter().filter(|s| needs_translation(&s.text)).collect();
    if !need.is_empty() {
        let untranslated = need
            .iter()
            .filter(|s| !HANGUL_RE.is_match(&by_index[&s.index]))
            .count();
        if untranslated as f64 / need.len() as f64 > 0.3 {
            return Err(msg(format!(
                "번역되지 않은 줄이 많음 ({untranslated}/{}) — 원문 그대로 반환됨",
                need.len()
            )));
        }
    }
    Ok(batch
        .iter()
        .map(|s| Item { index: s.index, text: by_index[&s.index].clone() })
        .collect())
}

// -------------------------------------------------------------------- 번역기
pub struct Translator {
    backend: Box<dyn Backend>,
    keys: Vec<String>,
    key_pos: usize,
    dead: HashSet<usize>,
    cancel: Arc<AtomicBool>,
    pub model: String,
    pub batch_size: usize,
    pub context_size: usize,
    pub batch_error_step: usize,
    pub temperature: f64,
    system: String,
    log: LogFn,
    orig: HashMap<i64, String>,
    /// 대기 시간의 단위 (기본 1초). 테스트에서 0 으로 줄인다.
    pub time_unit: Duration,
}

impl Translator {
    pub fn new(
        backend: Box<dyn Backend>,
        api_keys: &[String],
        model: &str,
        batch_size: usize,
        context_size: usize,
        description: &str,
        temperature: f64,
        log: LogFn,
    ) -> Result<Self, TranslateError> {
        let keys: Vec<String> = api_keys.iter().filter(|k| !k.is_empty()).cloned().collect();
        if keys.is_empty() {
            return Err(msg("API 키가 없습니다."));
        }
        let desc = if description.is_empty() {
            String::new()
        } else {
            format!("\nAdditional context from the user (terminology, tone):\n{description}")
        };
        Ok(Self {
            backend,
            keys,
            key_pos: 0,
            dead: HashSet::new(),
            cancel: Arc::new(AtomicBool::new(false)),
            model: model.to_string(),
            batch_size,
            context_size,
            batch_error_step: 30,
            temperature,
            system: SYSTEM_PROMPT.replace("{description}", &desc),
            log,
            orig: HashMap::new(),
            time_unit: Duration::from_secs(1),
        })
    }

    /// true 로 바꾸면 다음 batch 전(또는 대기 중)에 중단한다.
    pub fn cancel_handle(&self) -> Arc<AtomicBool> {
        self.cancel.clone()
    }

    pub fn log_fn(&self) -> LogFn {
        self.log.clone()
    }

    /// 현재 키 번호 (1부터)
    pub fn key_no(&self) -> usize {
        self.key_pos + 1
    }

    fn log(&self, m: &str) {
        (self.log)(m);
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    /// 취소되면 바로 깨어나는 대기 (Event.wait 와 같음).
    fn wait(&self, units: u32) {
        let end = Instant::now() + self.time_unit * units;
        while !self.cancelled() {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            std::thread::sleep(left.min(Duration::from_millis(100)));
        }
    }

    fn live_keys(&self) -> Vec<usize> {
        (0..self.keys.len()).filter(|i| !self.dead.contains(i)).collect()
    }

    /// 다음으로 사용 가능한 키로 순환 이동.
    fn switch_key(&mut self) {
        let live = self.live_keys();
        let nxt = live.iter().copied().find(|&i| i > self.key_pos).unwrap_or(live[0]);
        if nxt != self.key_pos {
            self.log(&format!("  → API 키 #{} 에서 #{} 로 전환", self.key_pos + 1, nxt + 1));
        }
        self.key_pos = nxt;
    }

    /// 컨텍스트용 원문 보관 (translate 가 entry.text 를 번역문으로 덮어쓰므로).
    pub fn set_originals(&mut self, entries: &[Entry]) {
        self.orig = entries.iter().map(|e| (e.index, e.text.clone())).collect();
    }

    fn request(
        &self,
        batch: &[Item],
        ctx_src: &[Item],
        ctx_dst: &[Item],
    ) -> Result<Vec<Item>, ReqError> {
        let mut prompt = String::new();
        if !ctx_src.is_empty() {
            prompt += &format!(
                "Previous context (already translated, for reference only)\noriginal: {}\ntranslated: {}\n\n",
                serde_json::to_string(ctx_src).unwrap(),
                serde_json::to_string(ctx_dst).unwrap()
            );
        }
        prompt += "Translate these subtitles:\n";
        prompt += &serde_json::to_string(batch).unwrap();
        let text = self
            .backend
            .generate(&self.keys[self.key_pos], &self.model, &self.system, &prompt, self.temperature)
            .map_err(ReqError::Api)?;
        if text.trim().is_empty() {
            return Err(ReqError::Invalid(msg("빈 응답 (안전 필터에 차단되었을 수 있음)")));
        }
        let data = match serde_json::from_str::<Value>(&text) {
            Ok(v) => v,
            Err(_) => repair(&text).map_err(ReqError::Invalid)?,
        };
        validate(batch, data).map_err(ReqError::Invalid)
    }

    /// entries[start..] 를 제자리에서 번역한다. 각 batch 후 on_batch(entries, 완료 수, 키 번호) 호출.
    pub fn translate<F>(
        &mut self,
        entries: &mut [Entry],
        start: usize,
        mut on_batch: F,
    ) -> Result<(), TranslateError>
    where
        F: FnMut(&[Entry], usize, usize) -> Result<(), TranslateError>,
    {
        let total = entries.len();
        let mut pos = start;
        let full = self.batch_size.min(total).max(1);
        let mut size = full;
        let mut errors: usize = 0; // 일반 오류 연속 횟수 (3회면 중단)
        let mut key_streak: usize = 0; // 한도 초과로 연달아 실패한 키 수
        let mut rounds: u32 = 0; // 모든 키가 실패해 60초 대기한 횟수
        while pos < total {
            if self.cancelled() {
                return Err(TranslateError::Cancelled);
            }
            let end = (pos + size).min(total);
            let batch: Vec<Item> = entries[pos..end]
                .iter()
                .map(|e| Item { index: e.index, text: e.text.clone() })
                .collect();
            let prev = &entries[pos.saturating_sub(self.context_size)..pos]; // 이미 번역된 직전 줄들
            let ctx_src: Vec<Item> = prev
                .iter()
                .map(|e| Item {
                    index: e.index,
                    text: self.orig.get(&e.index).cloned().unwrap_or_else(|| e.text.clone()),
                })
                .collect();
            let ctx_dst: Vec<Item> =
                prev.iter().map(|e| Item { index: e.index, text: e.text.clone() }).collect();

            let err = match self.request(&batch, &ctx_src, &ctx_dst) {
                Ok(result) => {
                    for (e, r) in entries[pos..end].iter_mut().zip(result) {
                        e.text = r.text;
                    }
                    pos = end;
                    errors = 0;
                    key_streak = 0;
                    rounds = 0;
                    size = full; // 성공하면 원래 크기로 복원
                    on_batch(entries, pos, self.key_no())?;
                    continue;
                }
                Err(e) => e,
            };

            let (kind, api) = match &err {
                ReqError::Api(a) => (classify_error(a.code, &a.to_string()), Some(a)),
                ReqError::Invalid(_) => (ErrorKind::Other, None),
            };
            if let Some(a) = api {
                if a.code == Some(404) || a.to_string().to_lowercase().contains("not_found") {
                    // 모델이 없거나 더 이상 제공되지 않음 -> 재시도해도 소용없으므로 즉시 중단
                    return Err(msg(format!(
                        "모델 '{}' 을(를) 사용할 수 없습니다. 다른 모델을 선택하세요 (예: {DEFAULT_MODEL}).\n{}",
                        self.model,
                        truncate(&a.to_string(), 200)
                    )));
                }
            }
            // 서버 과부하(503/500)도 키가 여러 개면 즉시 다음 키로 전환 (한도 초과로 503 이 오는 경우 대응)
            let rotate = matches!(kind, ErrorKind::Quota | ErrorKind::BadKey)
                || (kind == ErrorKind::Server && self.live_keys().len() > 1);
            if rotate {
                let why = match kind {
                    ErrorKind::Quota => "한도 초과",
                    ErrorKind::BadKey => "키 오류",
                    _ => "서버 오류",
                };
                self.log(&format!("  ! API 키 #{} {why}: {}", self.key_no(), truncate(&err.to_string(), 120)));
                if kind == ErrorKind::BadKey {
                    self.dead.insert(self.key_pos);
                } else {
                    key_streak += 1;
                }
                if self.live_keys().is_empty() {
                    return Err(msg("사용 가능한 API 키가 없습니다."));
                }
                self.switch_key();
                if kind != ErrorKind::BadKey && key_streak >= self.live_keys().len() {
                    rounds += 1;
                    key_streak = 0;
                    if rounds >= MAX_KEY_ROUNDS {
                        let what = if kind == ErrorKind::Quota {
                            "한도가 소진되었습니다"
                        } else {
                            "서버 오류(과부하)로 실패했습니다"
                        };
                        return Err(msg(format!(
                            "모든 API 키의 {what}. 잠시 후 다시 실행하면 이어서 번역합니다."
                        )));
                    }
                    self.log(&format!("  모든 API 키 실패 — 60초 대기 후 다시 시도 ({rounds}/{MAX_KEY_ROUNDS})"));
                    self.wait(60);
                }
                continue;
            }

            errors += 1;
            self.log(&format!("  ! 오류({errors}/3): {err}"));
            if errors >= 3 {
                return Err(msg("연속 3회 실패로 중단합니다. (.progress 로 이어서 가능)"));
            }
            self.wait(if kind == ErrorKind::Server { 60 } else { 5 });
            let shrunk = size.saturating_sub(self.batch_error_step * errors);
            size = size.min(10).max(shrunk);
        }
        Ok(())
    }
}

/// "a.srt" + ".progress" -> "a.srt.progress" (확장자 뒤에 덧붙임)
fn append_ext(p: &Path, ext: &str) -> PathBuf {
    let mut s = p.as_os_str().to_os_string();
    s.push(ext);
    PathBuf::from(s)
}

fn resolve(p: &Path) -> String {
    let c = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let s = c.to_string_lossy().into_owned();
    s.strip_prefix(r"\\?\").map(String::from).unwrap_or(s)
}

/// src(.srt) 를 번역해 dst 에 저장. on_progress(done, total, key_no) 은 시작 시와 batch 마다 호출.
pub fn run(
    src: &Path,
    dst: &Path,
    translator: &mut Translator,
    resume: bool,
    on_progress: &mut dyn FnMut(usize, usize, usize),
) -> Result<(), TranslateError> {
    let log = translator.log_fn();
    let mut entries = parse_srt(&read_text(src)?);
    if entries.is_empty() {
        return Err(msg("SRT 에서 자막을 찾지 못했습니다."));
    }
    translator.set_originals(&entries);
    let total = entries.len();

    let progress = append_ext(dst, ".progress");
    let src_id = resolve(src);
    let mut start = 0usize;
    if resume && progress.exists() && dst.exists() {
        let mut try_resume = || -> Option<usize> {
            let p: Value = serde_json::from_str(&std::fs::read_to_string(&progress).ok()?).ok()?;
            let partial = parse_srt(&read_text(dst).ok()?);
            if p.get("input")?.as_str()? == src_id && p.get("total")?.as_u64()? as usize == total {
                let start = (p.get("done")?.as_u64()? as usize).min(partial.len());
                for (e, d) in entries.iter_mut().zip(&partial).take(start) {
                    e.text = d.text.clone();
                }
                Some(start)
            } else {
                None
            }
        };
        start = try_resume().unwrap_or(0);
        if start > 0 {
            log(&format!("이어서 번역: {start}/{total} 줄 완료됨"));
        }
    }

    // 번역 안 된 뒷부분은 원문 그대로 두고, 진행 위치만 .progress 에 기록
    let save = |entries: &[Entry], done: usize| -> Result<(), TranslateError> {
        let tmp = append_ext(dst, ".tmp");
        std::fs::write(&tmp, format_srt(entries))?;
        std::fs::rename(&tmp, dst)?;
        let meta = serde_json::json!({"input": src_id, "done": done, "total": total});
        std::fs::write(&progress, meta.to_string())?;
        log(&format!("  [{done}/{total}] 저장됨"));
        Ok(())
    };

    on_progress(start, total, translator.key_no());
    translator.translate(&mut entries, start, |es, done, key_no| {
        save(es, done)?;
        on_progress(done, total, key_no);
        Ok(())
    })?;
    let _ = std::fs::remove_file(append_ext(dst, ".progress"));
    log(&format!("완료: {}", dst.display()));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    type Script = Mutex<Vec<Result<String, ApiError>>>;

    /// 정해진 응답을 순서대로 돌려주고, 각 호출에 쓰인 키를 기록한다.
    struct Mock {
        script: Arc<Script>,
        keys_used: Arc<Mutex<Vec<String>>>,
    }
    impl Backend for Mock {
        fn generate(&self, key: &str, _m: &str, _s: &str, prompt: &str, _t: f64) -> Result<String, ApiError> {
            self.keys_used.lock().unwrap().push(key.to_string());
            let mut s = self.script.lock().unwrap();
            if s.is_empty() {
                // 스크립트가 없으면 요청 항목을 "번역" 해서 돌려준다.
                let json = prompt.rsplit("Translate these subtitles:\n").next().unwrap();
                let items: Vec<Item> = serde_json::from_str(json).unwrap();
                let out: Vec<Item> =
                    items.into_iter().map(|i| Item { index: i.index, text: format!("번역:{}", i.text) }).collect();
                return Ok(serde_json::to_string(&out).unwrap());
            }
            s.remove(0)
        }
    }

    fn api_err(code: u16, m: &str) -> Result<String, ApiError> {
        Err(ApiError { code: Some(code), message: m.into() })
    }

    fn make(keys: &[&str], script: Vec<Result<String, ApiError>>, batch: usize) -> (Translator, Arc<Mutex<Vec<String>>>) {
        let used = Arc::new(Mutex::new(vec![]));
        let mock = Mock { script: Arc::new(Mutex::new(script)), keys_used: used.clone() };
        let keys: Vec<String> = keys.iter().map(|s| s.to_string()).collect();
        let mut t = Translator::new(Box::new(mock), &keys, "m", batch, 2, "", 0.3, Arc::new(|_| {})).unwrap();
        t.time_unit = Duration::ZERO;
        (t, used)
    }

    fn entries(n: usize) -> Vec<Entry> {
        (1..=n)
            .map(|i| Entry {
                index: i as i64,
                start: "00:00:01,000".into(),
                end: "00:00:02,000".into(),
                text: format!("Hello number {i}"),
                extra: String::new(),
            })
            .collect()
    }

    #[test]
    fn classify() {
        assert_eq!(classify_error(Some(429), ""), ErrorKind::Quota);
        assert_eq!(classify_error(None, "RESOURCE_EXHAUSTED"), ErrorKind::Quota);
        assert_eq!(classify_error(Some(400), "API key not valid"), ErrorKind::BadKey);
        assert_eq!(classify_error(Some(503), "x"), ErrorKind::Server);
        assert_eq!(classify_error(Some(400), "bad request"), ErrorKind::Other);
    }

    #[test]
    fn translates_in_batches() {
        let (mut t, _) = make(&["k1"], vec![], 2);
        let mut es = entries(5);
        t.set_originals(&es);
        let mut calls = vec![];
        t.translate(&mut es, 0, |_, done, _| { calls.push(done); Ok(()) }).unwrap();
        assert_eq!(calls, [2, 4, 5]);
        assert!(es.iter().all(|e| e.text.starts_with("번역:")));
    }

    #[test]
    fn quota_rotates_to_next_key() {
        let (mut t, used) = make(&["k1", "k2"], vec![api_err(429, "RESOURCE_EXHAUSTED")], 10);
        let mut es = entries(2);
        t.translate(&mut es, 0, |_, _, _| Ok(())).unwrap();
        assert_eq!(*used.lock().unwrap(), ["k1", "k2"]);
        assert_eq!(t.key_no(), 2);
    }

    #[test]
    fn all_keys_recover_after_wait() {
        // 모든 키가 첫 라운드엔 한도 초과였다가 대기 후 복구 (test_all_keys_recover_after_wait)
        let script = (0..3).map(|_| api_err(429, "RESOURCE_EXHAUSTED")).collect();
        let (mut t, used) = make(&["k1", "k2", "k3"], script, 10);
        let mut es = entries(2);
        t.translate(&mut es, 0, |_, _, _| Ok(())).unwrap();
        assert!(es.iter().all(|e| e.text.starts_with("번역:")));
        assert_eq!(used.lock().unwrap().len(), 4);
    }

    #[test]
    fn exhausted_key_mid_run_moves_on() {
        // 첫 batch 는 #1 로 성공, 두 번째 batch 에서 #1 이 한도 초과 -> #2 로 이어서 번역
        let script = vec![
            Ok(r#"[{"index":1,"text":"번역:1"},{"index":2,"text":"번역:2"}]"#.to_string()),
            api_err(429, "quota exceeded"),
        ];
        let (mut t, used) = make(&["k1", "k2"], script, 2);
        let mut es = entries(4);
        t.set_originals(&es);
        t.translate(&mut es, 0, |_, _, _| Ok(())).unwrap();
        assert!(es.iter().all(|e| e.text.starts_with("번역:")));
        assert_eq!(*used.lock().unwrap(), ["k1", "k1", "k2"]);
        assert_eq!(t.key_no(), 2);
    }

    #[test]
    fn no_keys_is_an_error() {
        let mock = Mock { script: Arc::new(Mutex::new(vec![])), keys_used: Arc::new(Mutex::new(vec![])) };
        let keys = vec![String::new(), String::new()];
        assert!(Translator::new(Box::new(mock), &keys, "m", 10, 2, "", 0.3, Arc::new(|_| {})).is_err());
    }

    #[test]
    fn bad_key_is_dropped_and_all_dead_fails() {
        let (mut t, _) = make(&["k1"], vec![api_err(400, "API key not valid")], 10);
        let mut es = entries(1);
        let e = t.translate(&mut es, 0, |_, _, _| Ok(())).unwrap_err();
        assert_eq!(e, TranslateError::Msg("사용 가능한 API 키가 없습니다.".into()));
    }

    #[test]
    fn exhausted_keys_give_up_after_rounds() {
        let script = (0..20).map(|_| api_err(429, "quota")).collect();
        let (mut t, _) = make(&["k1", "k2"], script, 10);
        let mut es = entries(1);
        let e = t.translate(&mut es, 0, |_, _, _| Ok(())).unwrap_err();
        assert!(e.to_string().contains("한도가 소진"));
    }

    #[test]
    fn invalid_response_retries_then_aborts() {
        let bad = || Ok("[]".to_string());
        let (mut t, used) = make(&["k1"], vec![bad(), bad(), bad()], 10);
        let mut es = entries(2);
        let e = t.translate(&mut es, 0, |_, _, _| Ok(())).unwrap_err();
        assert!(e.to_string().contains("연속 3회 실패"));
        assert_eq!(used.lock().unwrap().len(), 3);
    }

    #[test]
    fn invalid_response_text_with_500_is_not_a_server_error() {
        // "줄 수 불일치: 요청 503" 같은 검증 메시지가 서버 오류로 오분류되면 안 된다.
        let bad = || Ok("[]".to_string());
        let (mut t, used) = make(&["k1", "k2"], vec![bad(), bad(), bad()], 10);
        let mut es = entries(503);
        let _ = t.translate(&mut es, 0, |_, _, _| Ok(()));
        assert!(used.lock().unwrap().iter().all(|k| k == "k1"));
    }

    #[test]
    fn not_found_model_aborts_immediately() {
        let (mut t, used) = make(&["k1"], vec![api_err(404, "NOT_FOUND")], 10);
        let mut es = entries(1);
        let e = t.translate(&mut es, 0, |_, _, _| Ok(())).unwrap_err();
        assert!(e.to_string().contains("사용할 수 없습니다"));
        assert_eq!(used.lock().unwrap().len(), 1);
    }

    #[test]
    fn untranslated_response_is_rejected() {
        let batch = vec![Item { index: 1, text: "Hello there".into() }];
        let data = serde_json::json!([{"index": 1, "text": "Hello there"}]);
        assert!(validate(&batch, data).unwrap_err().to_string().contains("번역되지 않은"));
        let ok = serde_json::json!({"translations": [{"index": "1", "text": "안녕"}]});
        assert_eq!(validate(&batch, ok).unwrap()[0].text, "안녕");
    }

    #[test]
    fn cancel_before_start() {
        let (mut t, _) = make(&["k1"], vec![], 10);
        t.cancel_handle().store(true, Ordering::SeqCst);
        let mut es = entries(1);
        assert_eq!(t.translate(&mut es, 0, |_, _, _| Ok(())), Err(TranslateError::Cancelled));
    }

    #[test]
    fn run_saves_progress_and_resumes() {
        let dir = std::env::temp_dir().join(format!("gemini_srt_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("a.en.srt");
        let dst = dir.join("a.ko.srt");
        std::fs::write(&src, format_srt(&entries(4))).unwrap();

        // 첫 실행: 두 번째 batch 에서 연속 실패 -> 첫 batch 까지 저장된 상태로 중단
        let bad = || Ok("[]".to_string());
        let mut script = vec![Ok(serde_json::to_string(&[
            Item { index: 1, text: "번역1".into() },
            Item { index: 2, text: "번역2".into() },
        ]).unwrap())];
        script.extend([bad(), bad(), bad()]);
        let (mut t, _) = make(&["k1"], script, 2);
        assert!(run(&src, &dst, &mut t, true, &mut |_, _, _| {}).is_err());
        assert!(append_ext(&dst, ".progress").exists());

        // 두 번째 실행: 3번째 줄부터 이어서
        let (mut t2, _) = make(&["k1"], vec![], 2);
        let mut seen = vec![];
        run(&src, &dst, &mut t2, true, &mut |d, _, _| seen.push(d)).unwrap();
        assert_eq!(seen[0], 2);
        let out = parse_srt(&read_text(&dst).unwrap());
        assert_eq!(out[0].text, "번역1");
        assert!(out[2].text.starts_with("번역:"));
        assert!(!append_ext(&dst, ".progress").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
